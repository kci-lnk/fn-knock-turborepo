use super::*;

const BUILTIN: &str = "stun:stun.cloudflare.com:3478";

// Use the original mapping, before gateway projection drops service_role.
// Keep this check in sync across edits, startup/reconciliation and login.
pub(crate) fn p2p_mapping_enabled(mapping: &Map<String, Value>) -> bool {
    if mapping.get("p2p_enabled").and_then(Value::as_bool) != Some(true)
        || mapping.get("use_auth").and_then(Value::as_bool) != Some(true)
        || mapping.get("service_role").and_then(Value::as_str) == Some("auth")
        || host_target_type(mapping.get("target_type")).ok() != Some(HOST_TARGET_TYPE_PROXY)
    {
        return false;
    }
    let Some(target) = mapping.get("target").and_then(Value::as_str) else {
        return false;
    };
    target.trim().split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }) && is_supported_proxy_target_url(target)
        && !is_auth_service_target(target)
}

fn valid_stun(value: &str) -> bool {
    let Some(address) = value.strip_prefix("stun:") else {
        return false;
    };
    if address.len() > 260
        || !address
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c))
    {
        return false;
    }
    let Ok(parsed) = Url::parse(&format!("http://{address}")) else {
        return false;
    };
    if address.ends_with(':') || parsed.port() == Some(0) {
        return false;
    }
    match parsed.host() {
        Some(url::Host::Domain(host)) => {
            let name = host.strip_suffix('.').unwrap_or(host);
            name.len() <= 253
                && name.split('.').all(|label| {
                    (1..=63).contains(&label.len())
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                })
        }
        Some(_) => true,
        None => false,
    }
}

fn normalize(value: &Value) -> Result<Value, String> {
    let mode = value["mode"].as_str().unwrap_or("");
    let mut urls = vec![];
    match mode {
        "builtin" => urls.push(BUILTIN),
        "off" => (),
        "custom" => {
            let list = value["urls"].as_array().ok_or("Missing STUN URLs")?;
            if !(1..=4).contains(&list.len()) {
                return Err("Provide 1 to 4 STUN URLs".into());
            }
            for url in list {
                urls.push(
                    url.as_str()
                        .filter(|v| valid_stun(v))
                        .ok_or("Invalid STUN URL")?,
                );
            }
        }
        _ => return Err("Invalid STUN mode".into()),
    }
    Ok(json!({"mode":mode,"urls":urls}))
}

fn settings(config: &Value) -> Value {
    match config.get("gateway_p2p") {
        None => json!({"mode":"builtin","urls":[BUILTIN]}),
        Some(value) => normalize(value).unwrap_or_else(|_| json!({"mode":"off","urls":[]})),
    }
}

pub(super) fn urls(config: &Value) -> Value {
    settings(config)["urls"].take()
}

// The mappings list polls only totals. Do not include individual
// connection details, user labels or global STUN settings in this response.
#[utoipa::path(get, path = "/api/admin/config/gateway/p2p/activity", tag = "config", operation_id = "get_api_admin_config_gateway_p2p_activity", responses((status = 200, description = "Active P2P users and throughput per host")))]
pub(super) async fn get_p2p_activity(State(state): State<AppState>) -> Response {
    let Ok(mut stats) = state.gateway.client.get_p2p_stats().await else {
        return response::error(StatusCode::BAD_GATEWAY, "Gateway unavailable");
    };
    no_store(json!({"applications": stats["applications"].take()}))
}

#[utoipa::path(get, path = "/api/admin/config/gateway/p2p", tag = "config", operation_id = "get_api_admin_config_gateway_p2p", responses((status = 200, description = "STUN settings, gateway counters and live connections")))]
pub(super) async fn get_p2p(State(state): State<AppState>) -> Response {
    let mut value = settings(&state.storage.store.config_snapshot());
    value["stats"] = state
        .gateway
        .client
        .get_p2p_stats()
        .await
        .unwrap_or(Value::Null);
    no_store(value)
}

fn no_store(value: Value) -> Response {
    let mut result = response::ok(value).into_response();
    result.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    result
}

#[utoipa::path(post, path = "/api/admin/config/gateway/p2p", tag = "config", operation_id = "post_api_admin_config_gateway_p2p", responses((status = 200, description = "Updated global STUN settings")))]
pub(super) async fn update_p2p(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let value = match normalize(&body) {
        Ok(value) => value,
        Err(err) => return response::error(StatusCode::BAD_REQUEST, err),
    };
    let result = with_host_mappings_runtime_transaction(&state, move |state| async move {
        let previous = state
            .storage
            .store
            .get_config()
            .await
            .map_err(|e| e.to_string())?;
        let mut next = previous.clone();
        next["gateway_p2p"] = value.clone();
        let apply = is_reverse_proxy_subdomain_mode(&previous) && urls(&previous) != urls(&next);
        let result = async {
            if apply {
                runtime::sync_go_host_rules_for_config_locked(&state, &next).await?;
            }
            state
                .storage
                .store
                .set_config_top_level_value("gateway_p2p", value)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(())
        }
        .await;
        if result.is_err() && apply {
            runtime::sync_go_host_rules_for_config_locked(&state, &previous).await?;
        }
        result
    })
    .await;
    match result {
        Ok(()) => get_p2p(State(state)).await,
        Err(err) => response::error(StatusCode::BAD_GATEWAY, err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn p2p_stun_policy() {
        assert_eq!(urls(&json!({})), json!([BUILTIN]));
        assert_eq!(urls(&json!({"gateway_p2p":{"mode":"off"}})), json!([]));
        for url in [
            "turn:a",
            "stun://a",
            "stun:user@example.com",
            "stun:a:65536",
            "stun:a?transport=tcp",
            "stun:a/path",
            "stun:.",
            "stun:a..example:3478",
            "stun:-example.com:3478",
            "stun:example.com:0",
        ] {
            assert!(!valid_stun(url));
        }
        assert!(valid_stun("stun:example.com:3478"));
        assert!(valid_stun("stun:[2001:db8::1]:3478"));
    }

    #[test]
    fn p2p_rejects_ineligible_mappings_before_projection() {
        let base = json!({"host":"app.example.com","target":"https://example.com","use_auth":true,"p2p_enabled":true});
        for patch in [
            json!({"target":"wss://example.com/socket"}),
            json!({"target":"ws://example.com"}),
            json!({"target_type":"file"}),
            json!({"service_role":"auth"}),
            json!({"disabled":true}),
            json!({"use_auth":false}),
        ] {
            let mut rule = base.clone();
            rule.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let config =
                json!({"run_type":1,"reverse_proxy_submode":"subdomain","host_mappings":[rule]});
            let payload = build_host_rules_payload_for_config(&config);
            assert_eq!(payload["items"][0]["p2p_enabled"], false, "{patch}");
            assert!(payload["items"][0].get("p2p_stun_urls").is_none());
        }
        let mut ws = base;
        ws["target"] = json!("wss://example.com/socket");
        let normalized = normalize_host_mappings_for_catalog(vec![ws], &json!({}), &[]).unwrap();
        assert_eq!(normalized[0]["p2p_enabled"], false);
    }

    #[test]
    fn p2p_is_opt_in_for_protected_subdomains_only() {
        let mut config = json!({"run_type":1,"reverse_proxy_submode":"subdomain","host_mappings":[
            {"host":"app.example.com","target":"http://localhost","use_auth":true,"p2p_enabled":true},
            {"host":"off.example.com","use_auth":true},
            {"host":"public.example.com","use_auth":false,"p2p_enabled":true}]});
        let payload = build_host_rules_payload_for_config(&config);
        assert_eq!(payload["items"][0]["p2p_stun_urls"], json!([BUILTIN]));
        assert_eq!(payload["items"][1]["p2p_enabled"], false);
        assert_eq!(payload["items"][2]["p2p_enabled"], false);
        config["run_type"] = json!(3);
        assert_eq!(
            build_host_rules_payload_for_config(&config)["items"][0]["p2p_enabled"],
            false
        );
    }
}
