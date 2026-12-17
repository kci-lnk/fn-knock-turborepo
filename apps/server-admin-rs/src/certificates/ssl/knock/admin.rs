use super::*;

pub(in crate::certificates::ssl) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(save))
        .routes(routes!(test_connection))
        .routes(routes!(retry))
        .routes(routes!(remove))
}

fn storage_error() -> Response {
    response::error(StatusCode::INTERNAL_SERVER_ERROR, "storage")
}

#[utoipa::path(
    get,
    path = "/api/admin/ssl/knock-targets",
    tag = "ssl",
    operation_id = "get_api_admin_ssl_knock_targets",
    responses((status = 200, description = "Knock push targets"))
)]
async fn list(State(state): State<AppState>) -> Response {
    let Ok(mut items) = targets(&state).await else {
        return storage_error();
    };
    if items.is_empty() {
        return response::ok(items).into_response();
    }
    let Ok(certs) = library(&state).await else {
        return storage_error();
    };
    for target in &mut items {
        let configured = credentials(&state).configured(&target.id);
        for sub in &mut target.subscriptions {
            if let Some(id) = source(&certs, &sub.source_id).and_then(|v| v["id"].as_str()) {
                sub.source_id = id.to_string();
                if !configured {
                    sub.result = "credentials".into();
                    sub.retry_at = 0;
                }
            } else {
                sub.retry_at = 0;
                sub.result = "missing".into();
            }
        }
    }
    response::ok(items).into_response()
}

async fn check(
    state: &AppState,
    input: &KnockInput,
    test: bool,
) -> Result<(Credential, String), &'static str> {
    let url = validated_url(&input.url, input.skip_tls_verify)?.to_string();
    let existing = if let Some(id) = &input.id {
        let _ssl = state.gateway.ssl_update_lock.lock().await;
        let target = targets(state)
            .await
            .map_err(|_| "storage")?
            .into_iter()
            .find(|t| t.id == *id)
            .ok_or("missing")?;
        if target.url != url {
            return Err("differentTarget");
        }
        Some(target)
    } else {
        None
    };
    let auth = if let Some(token) = supplied_token(input) {
        if !token
            .strip_prefix("fnk_cert_")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("credentials");
        }
        Credential {
            skip_tls_verify: input.skip_tls_verify,
            url,
            token: token.into(),
        }
    } else {
        let target = existing.as_ref().ok_or("credentials")?;
        let _ssl = state.gateway.ssl_update_lock.lock().await;
        let mut auth = secret(state, target)?;
        auth.skip_tls_verify = input.skip_tls_verify;
        // Recheck before relaxing verification. Tightening it or removing a
        // subscription must work even when the receiver is offline.
        if !test && (!input.skip_tls_verify || target.skip_tls_verify) {
            return Ok((auth, target.instance.clone()));
        }
        auth
    };
    let peer = probe(&auth, &identity(state).map_err(|_| "storage")?).await?;
    if existing.is_some_and(|target| target.instance != peer) {
        return Err("differentTarget");
    }
    Ok((auth, peer))
}

fn supplied_token(input: &KnockInput) -> Option<&str> {
    input
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[utoipa::path(
    post,
    path = "/api/admin/ssl/knock-targets/test",
    tag = "ssl",
    operation_id = "test_api_admin_ssl_knock_targets",
    request_body = KnockInput,
    responses((status = 200, description = "Test a Knock endpoint without sending a certificate"))
)]
async fn test_connection(State(state): State<AppState>, Json(input): Json<KnockInput>) -> Response {
    match check(&state, &input, true).await {
        Ok(_) => response::success_empty().into_response(),
        Err(code) => response::error(StatusCode::BAD_REQUEST, code),
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/ssl/knock-targets",
    tag = "ssl",
    operation_id = "post_api_admin_ssl_knock_targets",
    request_body = KnockInput,
    responses((status = 200, description = "Save a Knock target and enqueue selected certificates"))
)]
async fn save(State(state): State<AppState>, Json(input): Json<KnockInput>) -> Response {
    let name = input.name.trim();
    let ids = &input.certificate_ids;
    if name.is_empty()
        || name.chars().count() > 80
        || ids.is_empty()
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return response::error(StatusCode::BAD_REQUEST, "invalidInput");
    }
    let (auth, peer) = match check(&state, &input, false).await {
        Ok(value) => value,
        Err(code) => return response::error(StatusCode::BAD_REQUEST, code),
    };
    let _acme = state.gateway.acme_output_lock.lock().await;
    let _ssl = state.gateway.ssl_update_lock.lock().await;
    let (Ok(mut items), Ok(certs)) = (targets(&state).await, library(&state).await) else {
        return storage_error();
    };
    if items
        .iter()
        .any(|t| t.url == auth.url && Some(&t.id) != input.id.as_ref())
    {
        return response::error(StatusCode::CONFLICT, "duplicate");
    }
    let mut target = if let Some(id) = &input.id {
        let Some(index) = items.iter().position(|t| &t.id == id) else {
            return response::error(StatusCode::NOT_FOUND, "missing");
        };
        let old = items.remove(index);
        if old.instance != peer || old.url != auth.url {
            return response::error(StatusCode::CONFLICT, "differentTarget");
        }
        old
    } else {
        KnockTarget {
            id: new_id(),
            name: String::new(),
            url: auth.url.clone(),
            instance: peer,
            skip_tls_verify: input.skip_tls_verify,
            subscriptions: vec![],
        }
    };
    target.name = name.to_owned();
    target.skip_tls_verify = input.skip_tls_verify;
    let mut next = vec![];
    for id in &input.certificate_ids {
        let Some(cert) = certs.iter().find(|c| c["id"] == *id) else {
            return response::error(StatusCode::CONFLICT, "missing");
        };
        if cert["knock_path"]
            .as_array()
            .is_some_and(|p| p.iter().any(|x| x == target.instance.as_str()))
        {
            return response::error(StatusCode::CONFLICT, "cycle");
        }
        let mut sub = target
            .subscriptions
            .iter()
            .find(|s| source(&certs, &s.source_id).is_some_and(|c| c["id"] == *id))
            .cloned()
            .unwrap_or_else(|| KnockSubscription::new(id.clone()));
        sub.source_id = id.clone();
        sub.enqueue();
        next.push(sub);
    }
    target.subscriptions = next;
    // A blank token means keep the current credential. Never write an old
    // credential back after a concurrent rotation or backup restore.
    let replace_secret = supplied_token(&input).is_some();
    if !replace_secret && secret(&state, &target).as_ref() != Ok(&auth) {
        return response::error(StatusCode::CONFLICT, "credentials");
    }
    let store = credentials(&state);
    let Ok(previous) = store.read(&target.id) else {
        return storage_error();
    };
    let Ok(value) = serde_json::to_string(&auth) else {
        return storage_error();
    };
    if replace_secret && store.write(&target.id, &value).is_err() {
        return storage_error();
    }
    items.push(target.clone());
    if persist(&state, &items).await.is_err() {
        if !replace_secret {
            return storage_error();
        }
        if let Some(old) = previous {
            let _ = store.write(&target.id, &old);
        } else {
            let _ = store.delete(&target.id);
        }
        return storage_error();
    }
    state.gateway.knock_push_notify.notify_one();
    response::ok(target).into_response()
}

#[utoipa::path(
    post,
    path = "/api/admin/ssl/knock-targets/{id}/push/{stream}",
    tag = "ssl",
    operation_id = "push_api_admin_ssl_knock_target",
    params(("id" = String, Path), ("stream" = String, Path)),
    responses((status = 200, description = "Enqueue a manual push"))
)]
async fn retry(
    State(state): State<AppState>,
    AxumPath((id, stream)): AxumPath<(String, String)>,
) -> Response {
    let _ssl = state.gateway.ssl_update_lock.lock().await;
    let Ok(mut items) = targets(&state).await else {
        return storage_error();
    };
    let Some(sub) = items
        .iter_mut()
        .find(|t| t.id == id)
        .and_then(|t| t.subscriptions.iter_mut().find(|s| s.stream == stream))
    else {
        return response::error(StatusCode::NOT_FOUND, "missing");
    };
    sub.enqueue();
    if persist(&state, &items).await.is_err() {
        return storage_error();
    }
    state.gateway.knock_push_notify.notify_one();
    response::success_empty().into_response()
}

#[utoipa::path(
    delete,
    path = "/api/admin/ssl/knock-targets/{id}",
    tag = "ssl",
    operation_id = "delete_api_admin_ssl_knock_target",
    params(("id" = String, Path)),
    responses((status = 200, description = "Stop pushing to this endpoint"))
)]
async fn remove(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let _ssl = state.gateway.ssl_update_lock.lock().await;
    let Ok(mut items) = targets(&state).await else {
        return storage_error();
    };
    let Some(index) = items.iter().position(|t| t.id == id) else {
        return response::error(StatusCode::NOT_FOUND, "missing");
    };
    items.remove(index);
    if persist(&state, &items).await.is_err() || credentials(&state).delete(&id).is_err() {
        return storage_error();
    }
    response::success_empty().into_response()
}
