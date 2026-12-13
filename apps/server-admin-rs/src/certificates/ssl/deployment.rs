use super::*;

/// An empty expected ID means that the user saw no active certificate.
/// Recheck after the gateway sync, which can converge to a newer selection.
pub(crate) async fn finish_activation(
    state: &AppState,
    id: &str,
    expected: &str,
    t: &Translator,
) -> &'static str {
    let _guard = state.gateway.ssl_update_lock.lock().await;
    let Ok(config) = state.storage.store.get_config().await else {
        return "check_failed";
    };
    if id.is_empty()
        || config
            .pointer("/ssl/active_cert_id")
            .and_then(Value::as_str)
            != Some(id)
    {
        return "superseded";
    }
    if !expected.is_empty() {
        return "deployed";
    }
    if !crate::runtime_profile::auto_https_available(state) {
        return "unsupported";
    }
    match crate::runtime_config::enable_auto_https(state, t).await {
        Ok(details)
            if details.pointer("/runtime/status").and_then(Value::as_str) == Some("active") =>
        {
            "active"
        }
        Ok(_) => "redirect_failed",
        Err(error) => {
            tracing::warn!(%error, "could not persist automatic HTTPS after certificate activation");
            "redirect_failed"
        }
    }
}

pub(crate) async fn sync_ssl_deployment_to_gateway(
    state: &AppState,
    config: Option<&Value>,
) -> anyhow::Result<()> {
    const MAX_CONVERGENCE_ATTEMPTS: usize = 32;

    let _guard = state.gateway.ssl_deployment_lock.lock().await;
    let mut target = match config {
        Some(config) => config.clone(),
        None => state.storage.store.get_config().await?,
    };
    for _ in 0..MAX_CONVERGENCE_ATTEMPTS {
        // A caller may have prepared `target` before waiting for the
        // deployment lock. Never send that stale snapshot to the gateway:
        // first converge it to the latest persisted SSL state, then apply.
        // This prevents an older manual/ACME request from briefly replacing a
        // newer Certd deployment while both requests are completing.
        let current = state.storage.store.get_config().await?;
        target = prefer_persisted_ssl_configuration(&target, current);
        apply_ssl_deployment_to_gateway(state, &target).await?;
        let current = state.storage.store.get_config().await?;
        if same_ssl_configuration(&target, &current) {
            crate::panel_sync::notify_source_changed(state);
            return Ok(());
        }
        target = current;
    }
    Err(anyhow!(
        "SSL configuration changed too frequently while synchronizing the gateway"
    ))
}

async fn apply_ssl_deployment_to_gateway(state: &AppState, config: &Value) -> anyhow::Result<()> {
    let deployment = build_gateway_ssl_deployment_with_lan(
        config.get("ssl"),
        config.get(SSL_LAN_DEPLOYMENT_KEY),
    );
    let certificates = deployment
        .get("certificates")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let lan_enabled = deployment
        .pointer("/lan_deployment/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (status, value) = if certificates.is_empty() && !lan_enabled {
        state.gateway.client.clear_ssl().await?
    } else {
        state.gateway.client.set_ssl_deployment(&deployment).await?
    };
    if !status.is_success() || value.get("success").and_then(Value::as_bool) == Some(false) {
        return Err(anyhow!(
            "{}",
            value.get("message").and_then(Value::as_str).unwrap_or("")
        ));
    }
    Ok(())
}

fn same_ssl_configuration(left: &Value, right: &Value) -> bool {
    normalize_ssl_config(left.get("ssl")) == normalize_ssl_config(right.get("ssl"))
        && normalize_lan_deployment(left.get(SSL_LAN_DEPLOYMENT_KEY))
            == normalize_lan_deployment(right.get(SSL_LAN_DEPLOYMENT_KEY))
}

fn prefer_persisted_ssl_configuration(requested: &Value, persisted: Value) -> Value {
    if same_ssl_configuration(requested, &persisted) {
        requested.clone()
    } else {
        persisted
    }
}

#[cfg(test)]
pub(super) fn build_gateway_ssl_deployment(ssl: Option<&Value>) -> Value {
    build_gateway_ssl_deployment_with_lan(ssl, None)
}

pub(super) fn build_gateway_ssl_deployment_with_lan(
    ssl: Option<&Value>,
    lan: Option<&Value>,
) -> Value {
    let ssl = normalize_ssl_config(ssl);
    let deployment_mode =
        normalize_deployment_mode(ssl.get("deployment_mode").and_then(Value::as_str));
    let certificates = ssl
        .get("certificates")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let active_id = ssl
        .get("active_cert_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let active = certificates
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(active_id.as_str()))
        .cloned();
    if deployment_mode != "multi_sni" {
        let mut deployment = json!({
            "deployment_mode": "single_active",
            "certificates": active.as_ref().map(|certificate| gateway_certificate_payload(certificate, true)).into_iter().collect::<Vec<_>>()
        });
        deployment["lan_deployment"] = gateway_lan_deployment_payload(lan);
        return deployment;
    }
    let mut ordered = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(active) = active.clone() {
        if let Some(id) = active.get("id").and_then(Value::as_str) {
            seen.insert(id.to_string());
        }
        ordered.push(active.clone());
    }
    for certificate in certificates {
        let id = certificate.get("id").and_then(Value::as_str).unwrap_or("");
        if !id.is_empty() && seen.insert(id.to_string()) {
            ordered.push(certificate);
        }
    }
    let mut deployment = json!({
        "deployment_mode": "multi_sni",
        "certificates": ordered.iter().enumerate().map(|(index, certificate)| {
            let is_default = if active.is_some() {
                certificate.get("id").and_then(Value::as_str) == Some(active_id.as_str())
            } else {
                index == 0
            };
            gateway_certificate_payload(certificate, is_default)
        }).collect::<Vec<_>>()
    });
    deployment["lan_deployment"] = gateway_lan_deployment_payload(lan);
    deployment
}

fn gateway_lan_deployment_payload(lan: Option<&Value>) -> Value {
    let lan = normalize_lan_deployment(lan);
    json!({
        "enabled": lan.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        "addresses": lan.get("addresses").and_then(Value::as_array).cloned().unwrap_or_default()
    })
}

pub(super) fn gateway_certificate_payload(certificate: &Value, is_default: bool) -> Value {
    json!({
        "id": certificate.get("id").and_then(Value::as_str).unwrap_or(""),
        "label": certificate.get("label").and_then(Value::as_str).unwrap_or(""),
        "cert": certificate.get("cert").and_then(Value::as_str).unwrap_or(""),
        "key": certificate.get("key").and_then(Value::as_str).unwrap_or(""),
        "is_default": is_default
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssl_convergence_ignores_unrelated_config_and_detects_ssl_changes() {
        let first = json!({
            "ssl": { "deployment_mode": "single_active", "certificates": [] },
            "unrelated": 1
        });
        let same_ssl = json!({
            "ssl": { "deployment_mode": "single_active", "certificates": [] },
            "unrelated": 2
        });
        let changed_ssl = json!({
            "ssl": { "deployment_mode": "multi_sni", "certificates": [] },
            "unrelated": 2
        });
        let changed_lan = json!({
            "ssl": { "deployment_mode": "single_active", "certificates": [] },
            "ssl_lan_deployment": {
                "enabled": true,
                "addresses": ["192.168.31.98"],
                "cert": "cert",
                "key": "key"
            }
        });
        assert!(same_ssl_configuration(&first, &same_ssl));
        assert!(!same_ssl_configuration(&first, &changed_ssl));
        assert!(!same_ssl_configuration(&first, &changed_lan));
        assert_eq!(
            prefer_persisted_ssl_configuration(&first, same_ssl),
            first,
            "unrelated configuration changes must not replace the requested SSL snapshot",
        );
        assert_eq!(
            prefer_persisted_ssl_configuration(&first, changed_ssl.clone()),
            changed_ssl,
            "a newer persisted SSL snapshot must win before the gateway call",
        );
    }

    #[test]
    fn gateway_deployment_keeps_lan_allowlist_separate() {
        let deployment = build_gateway_ssl_deployment_with_lan(
            Some(&json!({ "deployment_mode": "single_active", "certificates": [] })),
            Some(&json!({
                "enabled": true,
                "addresses": ["192.168.31.98"]
            })),
        );
        assert_eq!(deployment["certificates"], json!([]));
        assert_eq!(deployment["lan_deployment"]["enabled"], json!(true));
        assert_eq!(
            deployment["lan_deployment"]["addresses"],
            json!(["192.168.31.98"])
        );
    }
}
