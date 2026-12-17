use super::*;

pub(crate) fn start(state: AppState) {
    let task = state.clone();
    state.spawn_background("knock-certificate-push", async move {
        let mut timer = tokio::time::interval(Duration::from_secs(30));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = task.shutdown.cancelled() => break,
                _ = timer.tick() => {},
                _ = task.gateway.knock_push_notify.notified() => {},
            }
            tokio::select! {
                _ = task.shutdown.cancelled() => break,
                result = dispatch(&task) => if result.is_err() {
                    tracing::warn!("Unable to reconcile Knock certificate targets");
                }
            }
        }
    });
}

pub(super) async fn dispatch(state: &AppState) -> anyhow::Result<()> {
    let items = targets(state).await?;
    if items.is_empty() {
        return Ok(());
    }
    // A single inexpensive scan for the common case (no updates). Any job
    // selected here is checked again under the issuance locks before sending.
    let certs = library(state).await?;
    for target in items {
        for sub in target.subscriptions {
            let current = source(&certs, &sub.source_id)
                .map(version)
                .unwrap_or_default();
            if !due(&sub, &current) {
                continue;
            }
            // Re-read before each send: a preceding network request may have
            // taken seconds and the administrator may have cancelled the rest.
            let Some(job) = snapshot(state, &target.id, &sub.stream).await? else {
                continue;
            };
            let result = deliver(state, &job).await;
            record(state, job, result).await?;
        }
    }
    Ok(())
}

struct Job {
    target: KnockTarget,
    auth: Result<Credential, &'static str>,
    subscription: KnockSubscription,
    version: String,
    certificate: Option<Value>,
}

fn version(cert: &Value) -> String {
    let pem = cert["cert"].as_str().unwrap_or_default();
    let key = cert["key"].as_str().unwrap_or_default();
    let mut digest = Sha256::new();
    digest.update(pem.trim().as_bytes());
    digest.update([0]);
    digest.update(key.trim().as_bytes());
    hex::encode(digest.finalize())
}

fn due(sub: &KnockSubscription, version: &str) -> bool {
    sub.result == "pending"
        || (sub.result != "missing"
            && (version != sub.version
                || (sub.retry_at > 0 && sub.retry_at <= time_utils::now_seconds())))
}

async fn snapshot(state: &AppState, id: &str, stream: &str) -> anyhow::Result<Option<Job>> {
    // ACME and external deployment can both roll back a saved library entry.
    // Keep the same lock order as issuance and release both before networking.
    let _acme = state.gateway.acme_output_lock.lock().await;
    let _ssl = state.gateway.ssl_update_lock.lock().await;
    let Some(target) = targets(state).await?.into_iter().find(|t| t.id == id) else {
        return Ok(None);
    };
    let Some(sub) = target
        .subscriptions
        .iter()
        .find(|s| s.stream == stream)
        .cloned()
    else {
        return Ok(None);
    };
    let certs = library(state).await?;
    let certificate = source(&certs, &sub.source_id);
    let version = certificate.map(version).unwrap_or_default();
    if !due(&sub, &version) {
        return Ok(None);
    }
    Ok(Some(Job {
        auth: secret(state, &target),
        target,
        subscription: sub,
        version,
        certificate: certificate.cloned(),
    }))
}

fn material(state: &AppState, cert: &Value) -> Result<(Material, String), &'static str> {
    let mut pem = cert["cert"]
        .as_str()
        .ok_or("invalidChain")?
        .trim()
        .to_owned();
    // An imported PEM file may contain multiple keys or unrelated data.
    // Send only a single service key and reject ambiguous bundles locally.
    let key = cert["key"].as_str().ok_or("invalidChain")?.trim();
    let (rest, block) = parse_x509_pem(key.as_bytes()).map_err(|_| "invalidChain")?;
    if !matches!(
        block.label.as_str(),
        "PRIVATE KEY" | "EC PRIVATE KEY" | "RSA PRIVATE KEY" | "DSA PRIVATE KEY"
    ) || !key.starts_with(&format!("-----BEGIN {}-----", block.label))
        || !rest.iter().all(u8::is_ascii_whitespace)
    {
        return Err("invalidChain");
    }
    let metadata = match external::certificate_metadata(&pem) {
        Ok(metadata) => metadata,
        Err(error) if error == "Certificate chain is incomplete" => {
            // Local CA issuance stores only the leaf. Verify the signature before
            // including the public issuer; never load its private key.
            let issuer =
                std::fs::read_to_string(ca_paths(state).cert).map_err(|_| "invalidChain")?;
            pem = format!("{pem}\n{}", issuer.trim());
            external::certificate_metadata(&pem).map_err(|_| "invalidChain")?
        }
        Err(_) => return Err("invalidChain"),
    };
    Ok((
        Material {
            cert: pem,
            key: key.to_owned(),
        },
        metadata.fingerprint_sha256,
    ))
}

async fn deliver(state: &AppState, job: &Job) -> Result<&'static str, &'static str> {
    let cert = job.certificate.as_ref().ok_or("missing")?;
    let local = identity(state).map_err(|_| "storage")?;
    let mut path: Vec<String> = match cert.get("knock_path") {
        Some(p) => serde_json::from_value(p.clone()).map_err(|_| "cycle")?,
        None => vec![],
    };
    if path.last() != Some(&local) {
        path.push(local.clone());
    }
    if !accept_path(&path, &job.target.instance) {
        return Err("cycle");
    }
    let auth = job.auth.as_ref().map_err(|e| *e)?;
    let (material, fingerprint) = material(state, cert)?;
    // Check endpoint identity before transmitting any PEM, including after a restore.
    if probe(auth, &local).await? != job.target.instance {
        return Err("differentTarget");
    }
    let Some(latest) = snapshot(state, &job.target.id, &job.subscription.stream)
        .await
        .map_err(|_| "storage")?
    else {
        return Err("cancelled");
    };
    if latest.subscription != job.subscription
        || latest.auth != job.auth
        || latest.target.instance != job.target.instance
        || latest.certificate != job.certificate
    {
        return Err("cancelled");
    }
    let ack = request(
        auth,
        &Packet::Deploy {
            destination: job.target.instance.clone(),
            stream: job.subscription.stream.clone(),
            path,
            material,
        },
    )
    .await?;
    let binding = auth.url.rsplit('/').next().ok_or("invalidUrl")?;
    if ack["binding_id"] != binding
        || ack["certificate_id"] != format!("external_{binding}_{}", job.subscription.stream)
        || ack["fingerprint_sha256"] != fingerprint
        || !ack["changed"].is_boolean()
    {
        return Err("incompatible");
    }
    Ok(if ack["changed"] == false {
        "unchanged"
    } else if ack["gateway_applied"] == true {
        "applied"
    } else {
        "stored"
    })
}

async fn record(
    state: &AppState,
    job: Job,
    result: Result<&'static str, &'static str>,
) -> anyhow::Result<()> {
    if result == Err("cancelled") {
        return Ok(());
    }
    let _ssl = state.gateway.ssl_update_lock.lock().await;
    let mut items = targets(state).await?;
    let Some(sub) = items
        .iter_mut()
        .find(|t| t.id == job.target.id)
        .filter(|t| t.instance == job.target.instance && secret(state, t) == job.auth)
        .and_then(|t| {
            t.subscriptions
                .iter_mut()
                .find(|s| s.stream == job.subscription.stream)
        })
    else {
        return Ok(());
    };
    if *sub != job.subscription {
        return Ok(());
    }
    if let Some(id) = job.certificate.as_ref().and_then(|c| c["id"].as_str()) {
        sub.source_id = id.into();
    }
    sub.updated_at = time_utils::now_iso();
    if job.version != sub.version {
        sub.attempts = 0;
    }
    sub.version = job.version;
    sub.retry_at = 0;
    if matches!(
        result,
        Err("connection" | "lanConnection" | "remote" | "storage")
    ) {
        let delay = (30_i64 << sub.attempts.min(7)).min(3600);
        sub.retry_at = time_utils::now_seconds() + delay;
        sub.attempts = sub.attempts.saturating_add(1);
    } else {
        sub.attempts = 0;
    }
    sub.result = result.unwrap_or_else(|code| code).into();
    persist(state, &items).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stale_results_cannot_consume_requeued_work_or_restored_targets() {
        let (_dir, state) = super::super::tests::instance().await;
        let cert = super::super::tests::cert("source", "test.example.com");
        let mut bundled = cert.clone();
        bundled["key"] = json!(format!(
            "{}\n{}",
            cert["key"].as_str().unwrap(),
            cert["key"].as_str().unwrap()
        ));
        assert!(material(&state, &cert).is_ok());
        assert!(matches!(material(&state, &bundled), Err("invalidChain")));
        assert_ne!(version(&cert), version(&bundled));
        state
            .storage
            .store
            .save_config(&json!({"ssl":{"certificates":[cert]}}))
            .await
            .unwrap();
        let mut target = KnockTarget {
            id: new_id(),
            name: "test".into(),
            url: format!("https://example.org/__certificates__/{}", new_id()),
            instance: new_id(),
            skip_tls_verify: false,
            subscriptions: vec![KnockSubscription::new("source".into())],
        };
        let stream = target.subscriptions[0].stream.clone();
        let store = credentials(&state);
        store
            .write(
                &target.id,
                &json!({"url":target.url,"token":"old"}).to_string(),
            )
            .unwrap();
        persist(&state, std::slice::from_ref(&target))
            .await
            .unwrap();
        let first = snapshot(&state, &target.id, &stream)
            .await
            .unwrap()
            .unwrap();
        target.subscriptions[0].enqueue();
        persist(&state, std::slice::from_ref(&target))
            .await
            .unwrap();
        record(&state, first, Err("connection")).await.unwrap();
        let next = snapshot(&state, &target.id, &stream)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.subscription.result, "pending");
        clear_credentials(&state).unwrap();
        record(&state, next, Ok("applied")).await.unwrap();
        assert_eq!(
            targets(&state).await.unwrap()[0].subscriptions[0].result,
            "pending"
        );
        dispatch(&state).await.unwrap();
        assert_eq!(
            targets(&state).await.unwrap()[0].subscriptions[0].result,
            "credentials"
        );
    }
}
