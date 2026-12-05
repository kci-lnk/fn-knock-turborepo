use super::*;

pub(super) async fn build_gateway_settings_response(state: &AppState) -> anyhow::Result<Value> {
    let config = state.storage.store.get_config().await?;
    build_gateway_settings_response_from_config(state, config).await
}

pub(super) async fn build_gateway_settings_response_from_config(
    state: &AppState,
    config: Value,
) -> anyhow::Result<Value> {
    let visibility_runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_VISIBILITY_RUNTIME_KEY)
        .await?
        .unwrap_or_else(default_gateway_visibility_runtime);
    let proxy_headers_runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_PROXY_HEADERS_RUNTIME_KEY)
        .await?
        .unwrap_or_else(default_gateway_proxy_headers_runtime);
    let host_response_runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_HOST_RESPONSE_RUNTIME_KEY)
        .await?
        .unwrap_or_else(default_gateway_host_response_runtime);

    let subdomain = config
        .get("subdomain_mode")
        .cloned()
        .unwrap_or_else(default_subdomain_mode);
    let reverse_proxy_throttle = normalize_reverse_proxy_throttle(
        config
            .get("reverse_proxy_throttle")
            .unwrap_or(&default_reverse_proxy_throttle()),
    );
    let visibility_config = normalize_gateway_visibility(
        config
            .get("gateway_visibility")
            .unwrap_or(&default_gateway_visibility()),
    );
    let proxy_headers_config = normalize_disabled_hosts_config(
        config
            .get("gateway_proxy_headers")
            .unwrap_or(&default_disabled_hosts_config()),
    );
    let host_response_config = normalize_disabled_hosts_config(
        config
            .get("gateway_host_response")
            .unwrap_or(&default_disabled_hosts_config()),
    );
    let proxy_headers_config = sanitize_disabled_hosts_config(&config, &proxy_headers_config);
    let host_response_config = sanitize_disabled_hosts_config(&config, &host_response_config);
    let crawler_blocker = normalize_gateway_crawler_blocker(
        config
            .get("gateway_crawler_blocker")
            .unwrap_or(&default_gateway_crawler_blocker()),
    );
    let portal = normalize_gateway_portal(
        config
            .get("gateway_portal")
            .unwrap_or(&default_gateway_portal()),
    );
    let unmatched_route = normalize_gateway_unmatched_route(
        config
            .get("gateway_unmatched_route")
            .unwrap_or(&default_gateway_unmatched_route()),
    );
    let host_mappings = config
        .get("host_mappings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let visible_hosts = visible_host_mappings(&host_mappings);
    let proxy_header_items =
        build_gateway_proxy_header_items(&visible_hosts, &proxy_headers_config);
    let host_response_items =
        build_gateway_host_response_items(&visible_hosts, &host_response_config);
    let proxy_protocol =
        build_gateway_proxy_protocol_response(&config).map_err(anyhow::Error::msg)?;

    Ok(json!({
        "auth_cache_ttl_seconds": subdomain
            .get("auth_cache_ttl_seconds")
            .and_then(number_floor)
            .unwrap_or(1),
        "auth_cache_unauthorized_ttl_seconds": subdomain
            .get("auth_cache_unauthorized_ttl_seconds")
            .and_then(number_floor)
            .unwrap_or(1),
        "reverse_proxy_throttle": reverse_proxy_throttle,
        "visibility": build_gateway_visibility_summary(&visibility_config, &visibility_runtime),
        "proxy_headers": build_gateway_proxy_headers_summary(&proxy_header_items, &proxy_headers_runtime),
        "host_response": build_gateway_host_response_summary(&host_response_items, &host_response_runtime),
        "proxy_protocol": proxy_protocol,
        "crawler_blocker": crawler_blocker,
        "portal": portal,
        "unmatched_route": unmatched_route,
    }))
}

pub(super) async fn get_gateway_proxy_protocol_details(state: &AppState) -> Result<Value, String> {
    let config = state
        .storage
        .store
        .get_config()
        .await
        .map_err(|error| error.to_string())?;
    build_gateway_proxy_protocol_response(&config)
}

pub(super) async fn get_gateway_visibility_details(state: &AppState) -> anyhow::Result<Value> {
    let config = state.storage.store.get_config().await?;
    let visibility_config = normalize_gateway_visibility(
        config
            .get("gateway_visibility")
            .unwrap_or(&default_gateway_visibility()),
    );
    let runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_VISIBILITY_RUNTIME_KEY)
        .await?
        .unwrap_or_else(default_gateway_visibility_runtime);
    Ok(json!({
        "config": visibility_config,
        "summary": build_gateway_visibility_summary(&visibility_config, &runtime),
    }))
}

pub(super) async fn update_gateway_visibility_inner(
    state: &AppState,
    body: &Value,
    translator: &Translator,
) -> Result<Value, String> {
    let Some(object) = body.as_object() else {
        return Err("Gateway visibility payload must be an object".to_string());
    };
    let compiled = compile_gateway_visibility_config(state, object).await?;
    proxy_config::with_host_mappings_runtime_transaction(state, |state| async move {
        let _guard = state.gateway.gateway_visibility_update_lock.lock().await;
        apply_gateway_visibility(&state, compiled, translator).await
    })
    .await
}

async fn apply_gateway_visibility(
    state: &AppState,
    compiled: CompiledGatewayVisibility,
    translator: &Translator,
) -> Result<Value, String> {
    let previous = state
        .storage
        .store
        .get_config()
        .await
        .map_err(|error| error.to_string())?;
    let mut next_config = previous.clone();
    let config_object = ensure_object(&mut next_config);
    config_object.insert("gateway_visibility".to_string(), compiled.config.clone());
    let mut policies = config_object
        .get("visibility_policies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(policy) = &compiled.policy {
        policies.insert(policy.id.clone(), policy.to_config_value());
    }
    let mut referenced = proxy_config::referenced_host_ipset_policy_ids(
        config_object
            .get("host_mappings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten(),
    );
    if let Some(policy_id) = compiled
        .config
        .get("policy_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        referenced.insert(policy_id.to_string());
    }
    policies.retain(|id, _| referenced.contains(id));
    config_object.insert("visibility_policies".to_string(), Value::Object(policies));

    let result = async {
        sync_gateway_visibility_runtime(state, &compiled.runtime).await?;
        state
            .storage
            .store
            .compare_and_set_config_with_runtime(
                &previous,
                &next_config,
                GATEWAY_VISIBILITY_RUNTIME_KEY,
                &compiled.runtime,
            )
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "configuration changed while updating gateway visibility".to_string())?;
        Ok::<_, String>(())
    }
    .await;
    if let Err(message) = result {
        let rollback_error = rollback_gateway_visibility(state, translator).await;
        return Err(rollback_message(
            translator,
            &message,
            rollback_error.as_deref(),
            "server.admin.gatewayVisibility.updateFailedRolledBack",
        ));
    }

    Ok(json!({
        "config": compiled.config,
        "summary": build_gateway_visibility_summary(&compiled.config, &compiled.runtime),
    }))
}

pub(super) async fn get_gateway_proxy_headers_details(
    state: &AppState,
    translator: &Translator,
) -> anyhow::Result<Value> {
    let config = state.storage.store.get_config().await?;
    let proxy_config = normalize_disabled_hosts_config(
        config
            .get("gateway_proxy_headers")
            .unwrap_or(&default_disabled_hosts_config()),
    );
    let sanitized_config = sanitize_disabled_hosts_config(&config, &proxy_config);
    let host_mappings = config_host_mappings(&config);
    let visible_hosts = visible_host_mappings(&host_mappings);
    let items = build_gateway_proxy_header_items(&visible_hosts, &sanitized_config);
    let runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_PROXY_HEADERS_RUNTIME_KEY)
        .await?
        .unwrap_or_else(default_gateway_proxy_headers_runtime);

    Ok(json!({
        "config": sanitized_config,
        "availability": build_proxy_headers_availability(&config, translator),
        "items": items,
        "summary": build_gateway_proxy_headers_summary(&items, &runtime),
    }))
}

pub(super) async fn update_gateway_proxy_headers_inner(
    state: &AppState,
    previous_config: &Value,
    body: &Value,
) -> Result<Value, String> {
    let requested = disabled_hosts_config_from_body(body)?;
    let compiled = compile_gateway_proxy_headers_state(previous_config, &requested);
    let mut next_config = previous_config.clone();
    ensure_object(&mut next_config)
        .insert("gateway_proxy_headers".to_string(), compiled.config.clone());

    state
        .storage
        .store
        .save_config(&next_config)
        .await
        .map_err(|error| error.to_string())?;
    state
        .storage
        .store
        .set_json_value(GATEWAY_PROXY_HEADERS_RUNTIME_KEY, &compiled.runtime)
        .await
        .map_err(|error| error.to_string())?;
    sync_gateway_proxy_headers_runtime(state, &compiled.runtime).await?;
    let translator = Translator::from_state(state).await;
    get_gateway_proxy_headers_details(state, &translator)
        .await
        .map_err(|error| error.to_string())
}

pub(super) async fn get_gateway_host_response_details(
    state: &AppState,
    translator: &Translator,
) -> anyhow::Result<Value> {
    let config = state.storage.store.get_config().await?;
    let host_response_config = normalize_disabled_hosts_config(
        config
            .get("gateway_host_response")
            .unwrap_or(&default_disabled_hosts_config()),
    );
    let sanitized_config = sanitize_disabled_hosts_config(&config, &host_response_config);
    let host_mappings = config_host_mappings(&config);
    let visible_hosts = visible_host_mappings(&host_mappings);
    let items = build_gateway_host_response_items(&visible_hosts, &sanitized_config);
    let runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_HOST_RESPONSE_RUNTIME_KEY)
        .await?
        .unwrap_or_else(default_gateway_host_response_runtime);

    Ok(json!({
        "config": sanitized_config,
        "availability": build_host_response_availability(&config, translator),
        "items": items,
        "summary": build_gateway_host_response_summary(&items, &runtime),
    }))
}

pub(super) async fn update_gateway_host_response_inner(
    state: &AppState,
    previous_config: &Value,
    body: &Value,
    translator: &Translator,
) -> Result<Value, String> {
    let requested = disabled_hosts_config_from_body(body)?;
    let compiled = compile_gateway_host_response_state(previous_config, &requested);
    let mut next_config = previous_config.clone();
    ensure_object(&mut next_config)
        .insert("gateway_host_response".to_string(), compiled.config.clone());

    state
        .storage
        .store
        .save_config(&next_config)
        .await
        .map_err(|error| error.to_string())?;
    state
        .storage
        .store
        .set_json_value(GATEWAY_HOST_RESPONSE_RUNTIME_KEY, &compiled.runtime)
        .await
        .map_err(|error| error.to_string())?;
    sync_gateway_host_response_runtime(state, previous_config, &compiled.runtime).await?;
    get_gateway_host_response_details(state, translator)
        .await
        .map_err(|error| error.to_string())
}
