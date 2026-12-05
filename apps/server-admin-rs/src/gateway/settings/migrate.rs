use super::*;
use std::collections::BTreeMap;

pub(crate) async fn migrate_visibility_policies_on_boot(state: &AppState) -> Result<(), String> {
    proxy_config::with_host_mappings_runtime_transaction(state, |state| async move {
        migrate_visibility_policies_locked(&state).await
    })
    .await
}

/// Migrates and synchronizes visibility while the caller owns the Host
/// Mapping transaction lock and lease. Backup import uses this variant so the
/// restored data cannot become visible between replacement and migration.
pub(crate) async fn migrate_visibility_policies_locked(state: &AppState) -> Result<(), String> {
    let _guard = state.gateway.gateway_visibility_update_lock.lock().await;
    let previous = state
        .storage
        .store
        .get_config()
        .await
        .map_err(|error| error.to_string())?;
    let previous_runtime = state
        .storage
        .store
        .get_json_value(GATEWAY_VISIBILITY_RUNTIME_KEY)
        .await
        .map_err(|error| error.to_string())?
        .unwrap_or_else(default_gateway_visibility_runtime);
    let migration_source = restore_referenced_policies(state, &previous).await?;
    let (candidate, runtime) =
        compile_visibility_policy_migration(&migration_source, &previous_runtime)?;

    let requires_visibility_sync = candidate
        .get("visibility_policies")
        .and_then(Value::as_object)
        .is_some_and(|policies| !policies.is_empty())
        || candidate
            .pointer("/gateway_visibility/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || candidate.get("host_mappings") != previous.get("host_mappings");
    if requires_visibility_sync {
        // Both gRPC setters decode and validate the packed ranges and digest.
        // Only persist after the matching Go process has accepted the exact
        // candidate policy table and any advanced-auth deactivation,
        // even when no usable policies remain.
        proxy_config::sync_go_host_rules_for_config_locked(state, &candidate).await?;
        sync_gateway_visibility_runtime(state, &runtime).await?;
    }

    if candidate != previous {
        state
            .storage
            .store
            .compare_and_set_config_with_runtime(
                &previous,
                &candidate,
                GATEWAY_VISIBILITY_RUNTIME_KEY,
                &runtime,
            )
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                "configuration changed while migrating visibility policies".to_string()
            })?;
    } else {
        state
            .storage
            .store
            .set_json_value(GATEWAY_VISIBILITY_RUNTIME_KEY, &runtime)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

async fn restore_referenced_policies(state: &AppState, previous: &Value) -> Result<Value, String> {
    let mut source = previous.clone();
    let root = ensure_object(&mut source);
    let mappings = root
        .get("host_mappings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let mut referenced = proxy_config::referenced_host_ipset_policy_ids(mappings.clone());
    let mut recovery_conditions: BTreeMap<&str, Vec<&Map<String, Value>>> = BTreeMap::new();
    for condition in mappings
        .filter_map(|mapping| {
            mapping
                .pointer("/advanced_auth/groups")
                .and_then(Value::as_array)
        })
        .flatten()
        .filter_map(|group| group.get("conditions").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_object)
        .filter(|condition| network_auth_condition(condition))
    {
        if let Some(id) = stored_auth_policy_id(condition) {
            recovery_conditions.entry(id).or_default().push(condition);
            referenced.insert(id.to_string());
        }
    }
    if let Some(id) = root
        .get("gateway_visibility")
        .and_then(|value| value.get("policy_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        referenced.insert(id.to_string());
    }
    let mut policies = root
        .get("visibility_policies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut recovered = 0usize;
    let mut missing = BTreeSet::new();
    for id in referenced {
        let valid = policies
            .get(&id)
            .is_some_and(|value| CompiledIpSet::from_config_value(&id, value).is_ok());
        if valid {
            continue;
        }
        let inline_policy = recovery_conditions
            .get(id.as_str())
            .into_iter()
            .flatten()
            .find_map(|condition| recover_inline_auth_policy(condition, &id));
        if let Some(policy) = inline_policy {
            policies.insert(id, policy.to_config_value());
            recovered += 1;
        } else {
            missing.insert(id);
        }
    }
    let cached = crate::cidr::cached_compiled_policies_by_id(state, missing)
        .await
        .map_err(|error| error.to_string())?;
    recovered += cached.len();
    policies.extend(
        cached
            .into_iter()
            .map(|(id, policy)| (id, policy.to_config_value())),
    );
    if recovered > 0 {
        tracing::info!(
            recovered,
            "recovered dangling compiled IP set references from stored rules or local CIDR caches"
        );
    }
    root.insert("visibility_policies".to_string(), Value::Object(policies));
    Ok(source)
}

fn compile_visibility_policy_migration(
    previous: &Value,
    previous_runtime: &Value,
) -> Result<(Value, Value), String> {
    let mut candidate = previous.clone();
    let root = ensure_object(&mut candidate);
    let mut policies = root
        .get("visibility_policies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(mappings) = root.get_mut("host_mappings").and_then(Value::as_array_mut) {
        for mapping in mappings.iter_mut() {
            let host = mapping
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>")
                .to_string();
            let Some(visibility) = mapping.get_mut("visibility").and_then(Value::as_object_mut)
            else {
                continue;
            };
            if visibility.get("mode").and_then(Value::as_str) != Some("custom") {
                visibility.remove("cidrs");
                visibility.remove("policy_id");
                visibility.remove("source_cidr_count");
                visibility.remove("range_count");
                continue;
            }

            let existing_id = visibility
                .get("policy_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string);
            let policy = if let Some(id) = existing_id {
                let encoded = policies.get(&id).ok_or_else(|| {
                    format!("Host mapping {host} visibility policy {id} is missing")
                })?;
                CompiledIpSet::from_config_value(&id, encoded)
                    .map_err(|error| {
                        format!("Host mapping {host} visibility policy is invalid: {error}")
                    })?
                    .into_current_format()
            } else {
                let cidrs = visibility
                    .get("cidrs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>();
                if cidrs.is_empty() {
                    return Err(format!(
                        "Host mapping {host} custom visibility has no compiled policy or legacy CIDRs"
                    ));
                }
                compile_ip_set(cidrs)
                    .map_err(|error| format!("Host mapping {host} visibility: {error}"))?
            };
            policies.insert(policy.id.clone(), policy.to_config_value());
            visibility.remove("cidrs");
            visibility.insert("policy_id".to_string(), Value::String(policy.id.clone()));
            visibility
                .entry("source_cidr_count".to_string())
                .or_insert_with(|| json!(policy.source_cidr_count));
            visibility
                .entry("range_count".to_string())
                .or_insert_with(|| json!(policy.range_count()));
        }

        for mapping in mappings.iter_mut() {
            migrate_advanced_auth_policy_references(mapping, &mut policies);
        }
    }

    let gateway_visibility = root
        .entry("gateway_visibility".to_string())
        .or_insert_with(default_gateway_visibility);
    let gateway = gateway_visibility
        .as_object_mut()
        .ok_or_else(|| "gateway visibility config must be an object".to_string())?;
    let enabled = gateway
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let global_policy = if enabled {
        if let Some(id) = gateway
            .get("policy_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let encoded = policies
                .get(id)
                .ok_or_else(|| format!("Gateway visibility policy {id} is missing"))?;
            Some(
                CompiledIpSet::from_config_value(id, encoded)
                    .map_err(|error| format!("Gateway visibility policy is invalid: {error}"))?
                    .into_current_format(),
            )
        } else {
            let cidrs = previous_runtime
                .get("cidrs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            Some(compile_ip_set(cidrs).map_err(|error| format!("Gateway visibility: {error}"))?)
        }
    } else {
        None
    };

    gateway.remove("cidrs");
    let runtime = if let Some(policy) = global_policy {
        policies.insert(policy.id.clone(), policy.to_config_value());
        gateway.insert("policy_id".to_string(), Value::String(policy.id.clone()));
        gateway
            .entry("source_cidr_count".to_string())
            .or_insert_with(|| json!(policy.source_cidr_count));
        gateway
            .entry("range_count".to_string())
            .or_insert_with(|| json!(policy.range_count()));
        json!({
            "enabled": true,
            "policy_id": policy.id,
            "source_cidr_count": gateway.get("source_cidr_count").cloned().unwrap_or_else(|| json!(0)),
            "range_count": gateway.get("range_count").cloned().unwrap_or_else(|| json!(policy.range_count())),
            "policy": policy_transport_value(&policy),
            "updated_at": previous_runtime.get("updated_at").cloned().unwrap_or_else(|| json!(time_utils::now_iso())),
        })
    } else {
        gateway.remove("policy_id");
        gateway.remove("source_cidr_count");
        gateway.remove("range_count");
        json!({
            "enabled": false,
            "policy_id": null,
            "source_cidr_count": 0,
            "range_count": 0,
            "policy": null,
            "updated_at": previous_runtime.get("updated_at").cloned().unwrap_or(Value::Null),
        })
    };
    let global_policy_id = gateway
        .get("policy_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let mut referenced = proxy_config::referenced_host_ipset_policy_ids(
        root.get("host_mappings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten(),
    );
    if let Some(id) = global_policy_id {
        referenced.insert(id);
    }
    policies.retain(|id, _| referenced.contains(id));
    root.insert("visibility_policies".to_string(), Value::Object(policies));
    Ok((candidate, runtime))
}

fn migrate_advanced_auth_policy_references(mapping: &mut Value, policies: &mut Map<String, Value>) {
    let host = mapping
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>")
        .to_string();
    let Some(advanced_auth) = mapping
        .get_mut("advanced_auth")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let was_quarantined =
        advanced_auth.remove("policy_recovery_required") == Some(Value::Bool(true));
    let enabled = advanced_auth.get("enabled").and_then(Value::as_bool) == Some(true);
    let mut needs_recovery = false;
    for condition in advanced_auth
        .get_mut("groups")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get_mut("conditions").and_then(Value::as_array_mut))
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        if !network_auth_condition(condition) {
            condition.remove("cidrs");
            continue;
        }
        let policy = match stored_auth_policy_id(condition) {
            Some(id) => policies
                .get(id)
                .ok_or_else(|| format!("policy {id} is missing"))
                .and_then(|encoded| CompiledIpSet::from_config_value(id, encoded))
                .and_then(|policy| {
                    if policy.range_count() == 0 {
                        Err(format!("policy {id} has no IP ranges"))
                    } else {
                        Ok(policy)
                    }
                }),
            None => compile_auth_cidrs(stored_auth_cidrs(condition)),
        };
        let policy = match policy {
            Ok(policy) => policy.into_current_format(),
            Err(error) => {
                if enabled || condition.get("policy_recovery_required") != Some(&Value::Bool(true))
                {
                    let condition_id = condition
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("<unknown>");
                    tracing::warn!(%host, %condition_id, %error, "preserved unresolved advanced authentication condition in a disabled draft");
                }
                if let Some(id) = condition
                    .remove("policy_id")
                    .filter(|id| id.as_str().is_some_and(|id| !id.trim().is_empty()))
                {
                    condition.insert("unresolved_policy_id".to_string(), id);
                }
                if condition
                    .get("cidrs")
                    .and_then(Value::as_array)
                    .is_none_or(|cidrs| cidrs.is_empty())
                    && let Some(cidrs) = condition.remove("unresolved_cidrs")
                {
                    condition.insert("cidrs".to_string(), cidrs);
                }
                condition.insert("policy_recovery_required".to_string(), Value::Bool(true));
                needs_recovery = true;
                continue;
            }
        };
        if condition.get("target").and_then(Value::as_str) == Some("source_ip")
            && condition
                .get("values")
                .and_then(Value::as_array)
                .is_none_or(|values| values.is_empty())
            && let Some(cidrs) = stored_auth_cidrs(condition)
        {
            condition.insert("values".to_string(), Value::Array(cidrs.to_vec()));
        }
        condition.remove("cidrs");
        condition.remove("unresolved_policy_id");
        condition.remove("unresolved_cidrs");
        condition.remove("policy_recovery_required");
        policies.insert(policy.id.clone(), policy.to_config_value());
        condition.insert("policy_id".to_string(), Value::String(policy.id.clone()));
        condition
            .entry("source_cidr_count".to_string())
            .or_insert_with(|| json!(policy.source_cidr_count));
        condition
            .entry("range_count".to_string())
            .or_insert_with(|| json!(policy.range_count()));
    }

    // Applying a subset could change the meaning of an AND/OR group. Keep the
    // full draft for editing and send only ordinary authentication at runtime.
    if needs_recovery {
        advanced_auth.insert("enabled".to_string(), Value::Bool(false));
    }
    // Only the old top-level marker identifies hosts stopped by the old repair.
    if was_quarantined {
        mapping["disabled"] = Value::Bool(false);
    }
}

fn network_auth_condition(condition: &Map<String, Value>) -> bool {
    matches!(
        condition.get("target").and_then(Value::as_str),
        Some("source_ip" | "source_region")
    )
}

fn stored_auth_policy_id(condition: &Map<String, Value>) -> Option<&str> {
    ["policy_id", "unresolved_policy_id"]
        .into_iter()
        .find_map(|key| {
            condition
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
}

fn stored_auth_cidrs(condition: &Map<String, Value>) -> Option<&[Value]> {
    ["cidrs", "unresolved_cidrs"].into_iter().find_map(|key| {
        condition
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .filter(|cidrs| !cidrs.is_empty())
    })
}

fn recover_inline_auth_policy(condition: &Map<String, Value>, id: &str) -> Option<CompiledIpSet> {
    let source_ip_values = if condition.get("target").and_then(Value::as_str) == Some("source_ip") {
        condition
            .get("values")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
    } else {
        None
    };
    [stored_auth_cidrs(condition), source_ip_values]
        .into_iter()
        .filter_map(|cidrs| compile_auth_cidrs(cidrs).ok())
        .find_map(|policy| policy.into_referenced_format(id))
}

fn compile_auth_cidrs(cidrs: Option<&[Value]>) -> Result<CompiledIpSet, String> {
    let cidrs = cidrs.ok_or_else(|| "no stored CIDRs".to_string())?;
    let cidrs = cidrs
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "invalid stored CIDRs".to_string())?;
    let policy = compile_ip_set(cidrs).map_err(|_| "invalid stored CIDRs".to_string())?;
    if policy.range_count() == 0 {
        return Err("no stored CIDRs".to_string());
    }
    Ok(policy)
}

fn policy_transport_value(policy: &CompiledIpSet) -> Value {
    let mut value = policy
        .to_config_value()
        .as_object()
        .cloned()
        .unwrap_or_default();
    value.insert("id".to_string(), Value::String(policy.id.clone()));
    Value::Object(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn migration_test_state(gateway_addr: String) -> (tempfile::TempDir, AppState) {
        let directory = tempfile::tempdir().unwrap();
        let mut settings = {
            let _environment = crate::test_support::EnvGuard::new(&[]);
            crate::settings::Settings::from_env()
        };
        settings.runtime_target = "linux".to_string();
        settings.data_dir = directory.path().join("data");
        settings.gateway_config_dir = directory.path().join("gateway");
        settings.sqlite_path = directory.path().join("fn-knock.sqlite3");
        settings.go_backend_grpc_addr = gateway_addr;
        settings.internal_rpc_token = "migration-recovery-test-token".to_string();
        settings.request_timeout = std::time::Duration::from_secs(2);
        let state = AppState::new(settings).await.unwrap();
        (directory, state)
    }

    #[tokio::test]
    async fn gateway_visibility_save_keeps_advanced_auth_policies_through_boot() {
        use axum::http::Response;
        use std::convert::Infallible;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let echo = tower::service_fn(|request: axum::http::Request<_>| async move {
            Ok::<_, Infallible>(
                Response::builder()
                    .header("content-type", "application/grpc")
                    .header("grpc-status", "0")
                    .body(request.into_body())
                    .unwrap(),
            )
        });
        let wrong_visibility_echo = Arc::new(AtomicBool::new(false));
        let visibility_echo = {
            let wrong_visibility_echo = wrong_visibility_echo.clone();
            tower::service_fn(move |request: axum::http::Request<_>| {
                let wrong_visibility_echo = wrong_visibility_echo.clone();
                async move {
                    let body = if wrong_visibility_echo.swap(false, Ordering::Relaxed) {
                        // An empty GatewayVisibilityConfig response echoes enabled=false.
                        Vec::from([0_u8; 5]).into()
                    } else {
                        request.into_body()
                    };
                    Ok::<_, Infallible>(
                        Response::builder()
                            .header("content-type", "application/grpc")
                            .header("grpc-status", "0")
                            .body(body)
                            .unwrap(),
                    )
                }
            })
        };
        let routes = tonic::service::Routes::default()
            .into_axum_router()
            .route_service(
                "/fnknock.v1.GatewayControlService/SetGatewayVisibility",
                visibility_echo,
            )
            .route_service("/fnknock.v1.GatewayControlService/SetHostRules", echo);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
            tonic::transport::Server::builder()
                .add_routes(routes.into())
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await
                .unwrap();
        }));
        let (_directory, state) = migration_test_state(format!("http://{address}")).await;
        let source_ip = compile_ip_set(["203.0.113.0/24"]).unwrap();
        let source_region = compile_ip_set(["198.51.100.0/24"]).unwrap();
        let stale_global = compile_ip_set(["192.0.2.0/24"]).unwrap();
        let original = json!({
            "run_type": 3,
            "gateway_visibility": {"enabled": true, "policy_id": stale_global.id},
            "visibility_policies": {
                (&source_ip.id): source_ip.to_config_value(),
                (&source_region.id): source_region.to_config_value(),
                (&stale_global.id): stale_global.to_config_value()
            },
            "host_mappings": [
                {"host": "active.example.com", "target": "http://127.0.0.1:8080", "use_auth": true,
                    "advanced_auth": {"enabled": true, "policy_version": "v1",
                        "idle_ttl_seconds": 3600, "max_lifetime_seconds": 7200,
                        "groups": [{"id": "network", "conditions": [{"id": "ip", "target": "source_ip",
                            "operator": "in_cidr", "values": ["203.0.113.0/24"], "policy_id": source_ip.id,
                            "source_cidr_count": 1, "range_count": 1}]}]}},
                {"host": "draft.example.com", "target": "http://127.0.0.1:8081", "use_auth": true,
                    "advanced_auth": {"enabled": false, "policy_version": "v1",
                        "groups": [{"id": "network", "conditions": [{"id": "region", "target": "source_region",
                            "operator": "in", "selections": [{"province": "甘肃"}], "policy_id": source_region.id,
                            "source_cidr_count": 1, "range_count": 1}]}]}}
            ]
        });
        state.storage.store.save_config(&original).await.unwrap();

        let response = super::super::handlers::update_gateway_visibility(
            State(state.clone()),
            axum::Json(json!({"enabled": false})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let saved = state.storage.store.get_config().await.unwrap();
        assert_eq!(saved["host_mappings"], original["host_mappings"]);
        assert_eq!(
            saved["visibility_policies"],
            json!({
                (&source_ip.id): source_ip.to_config_value(),
                (&source_region.id): source_region.to_config_value()
            })
        );
        let saved_runtime = state
            .storage
            .store
            .get_json_value(GATEWAY_VISIBILITY_RUNTIME_KEY)
            .await
            .unwrap();
        wrong_visibility_echo.store(true, Ordering::Relaxed);
        let response = super::super::handlers::update_gateway_visibility(
            State(state.clone()),
            axum::Json(json!({"enabled": true, "custom_cidrs": ["192.0.2.0/24"]})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert!(!wrong_visibility_echo.load(Ordering::Relaxed));
        assert_eq!(state.storage.store.get_config().await.unwrap(), saved);
        assert_eq!(
            state
                .storage
                .store
                .get_json_value(GATEWAY_VISIBILITY_RUNTIME_KEY)
                .await
                .unwrap(),
            saved_runtime
        );
        migrate_visibility_policies_on_boot(&state).await.unwrap();
        let migrated = state.storage.store.get_config().await.unwrap();
        assert_eq!(migrated["host_mappings"], original["host_mappings"]);
        assert_eq!(
            migrated["visibility_policies"],
            saved["visibility_policies"]
        );

        // Simulate a database previously affected by the bad pruning logic.
        let mut damaged = migrated.clone();
        damaged["visibility_policies"] = json!({});
        state
            .storage
            .store
            .compare_and_set_config_migration(&migrated, &damaged)
            .await
            .unwrap()
            .expect("store damaged legacy fixture");
        migrate_visibility_policies_on_boot(&state).await.unwrap();
        let repaired = state.storage.store.get_config().await.unwrap();
        assert_eq!(repaired["host_mappings"][0], original["host_mappings"][0]);
        assert_eq!(
            repaired["visibility_policies"][&source_ip.id],
            source_ip.to_config_value()
        );
        let draft = &repaired["host_mappings"][1]["advanced_auth"];
        assert_eq!(draft["enabled"], false);
        let condition = &draft["groups"][0]["conditions"][0];
        assert_eq!(condition["unresolved_policy_id"], source_region.id);
        assert_eq!(condition["selections"], json!([{"province": "甘肃"}]));
        assert!(condition.get("policy_id").is_none());
        migrate_visibility_policies_on_boot(&state).await.unwrap();
        assert_eq!(state.storage.store.get_config().await.unwrap(), repaired);
        server.abort();
        let _ = server.await;
    }

    #[test]
    fn migrates_shared_legacy_host_and_global_cidrs_once() {
        let previous = json!({
            "host_mappings": [
                {"host": "a.example.com", "visibility": {"mode": "custom", "cidrs": ["203.0.113.0/25", "203.0.113.128/25"]},
                    "advanced_auth": {"enabled": true, "groups": [{"conditions": [{"target": "source_ip",
                        "operator": "in_cidr", "cidrs": ["203.0.113.0/24"], "values": []}]}]}},
                {"host": "b.example.com", "visibility": {"mode": "custom", "cidrs": ["203.0.113.0/24"]}}
            ],
            "gateway_visibility": {"enabled": true}
        });
        let runtime = json!({
            "enabled": true,
            "cidrs": ["203.0.113.0/24"],
            "updated_at": "2026-01-01T00:00:00Z"
        });
        let (migrated, runtime) = compile_visibility_policy_migration(&previous, &runtime).unwrap();
        let policies = migrated["visibility_policies"].as_object().unwrap();
        assert_eq!(policies.len(), 1);
        let first_id = migrated["host_mappings"][0]["visibility"]["policy_id"]
            .as_str()
            .unwrap();
        assert_eq!(
            migrated["host_mappings"][1]["visibility"]["policy_id"],
            json!(first_id)
        );
        assert_eq!(migrated["gateway_visibility"]["policy_id"], json!(first_id));
        assert!(
            migrated["host_mappings"][0]["visibility"]
                .get("cidrs")
                .is_none()
        );
        assert_eq!(runtime["policy_id"], json!(first_id));
        let condition =
            &migrated["host_mappings"][0]["advanced_auth"]["groups"][0]["conditions"][0];
        assert_eq!(condition["policy_id"], first_id);
        assert_eq!(condition["values"], json!(["203.0.113.0/24"]));
        assert!(condition.get("cidrs").is_none());
    }

    #[test]
    fn refuses_custom_visibility_without_policy_or_legacy_cidrs() {
        let error = compile_visibility_policy_migration(
            &json!({
                "host_mappings": [{"host": "broken.example.com", "visibility": {"mode": "custom"}}]
            }),
            &json!({"enabled": false}),
        )
        .unwrap_err();
        assert!(error.contains("no compiled policy or legacy CIDRs"));
    }

    #[test]
    fn unresolved_advanced_auth_preserves_all_rules_as_an_inactive_draft() {
        let empty = compile_ip_set(std::iter::empty::<&str>()).unwrap();
        for enabled in [true, false] {
            for disabled in [true, false] {
                for condition in [
                    json!({"target": "source_ip", "operator": "not_in_cidr", "policy_id": "ipset-v2:missing", "values": ["198.51.100.0/24"]}),
                    json!({"target": "source_region", "operator": "in", "policy_id": "ipset-v2:broken", "selections": [{"province": "甘肃"}]}),
                    json!({"target": "source_region", "operator": "in"}),
                    json!({"target": "source_ip", "cidrs": ["invalid-cidr"]}),
                    json!({"target": "source_ip", "operator": "not_in_cidr", "policy_id": empty.id}),
                    json!({"target": "source_ip", "policy_recovery_required": true, "unresolved_policy_id": "ipset-v2:missing"}),
                ] {
                    let policy = compile_ip_set(["203.0.113.0/24"]).unwrap();
                    let healthy = json!({"host": "healthy.example.com", "advanced_auth": {"enabled": true,
                        "groups": [{"conditions": [{"target": "source_ip", "policy_id": policy.id,
                        "source_cidr_count": policy.source_cidr_count, "range_count": policy.range_count()}]}]}});
                    let original = json!({"host_mappings": [healthy.clone(), {
                        "host": "broken.example.com", "disabled": disabled, "use_auth": true,
                        "access_mode": "login_first", "target": "http://127.0.0.1:8080",
                        "advanced_auth": {"enabled": enabled, "idle_ttl_seconds": 7200,
                            "max_lifetime_seconds": 14400, "policy_version": "v1", "groups": [
                                {"id": "network", "conditions": [condition]},
                                {"id": "path", "conditions": [{"target": "url_path", "operator": "equals", "values": ["/health"]}]}
                            ]}
                    }], "visibility_policies": {(policy.id.clone()): policy.to_config_value(),
                        (&empty.id): empty.to_config_value(), "ipset-v2:broken": {"corrupt": true}}});
                    let (migrated, runtime) =
                        compile_visibility_policy_migration(&original, &json!({"enabled": false}))
                            .unwrap();
                    let mut expected = original["host_mappings"][1].clone();
                    expected["advanced_auth"]["enabled"] = json!(false);
                    let condition = expected["advanced_auth"]["groups"][0]["conditions"][0]
                        .as_object_mut()
                        .unwrap();
                    if let Some(id) = condition.remove("policy_id") {
                        condition.insert("unresolved_policy_id".to_string(), id);
                    }
                    condition.insert("policy_recovery_required".to_string(), json!(true));
                    assert_eq!(migrated["host_mappings"][0], healthy);
                    assert_eq!(migrated["host_mappings"][1], expected);
                    assert_eq!(
                        migrated["visibility_policies"].as_object().unwrap().len(),
                        1
                    );
                    assert_eq!(
                        compile_visibility_policy_migration(&migrated, &runtime).unwrap(),
                        (migrated.clone(), runtime)
                    );
                    let payload = proxy_config::build_host_rules_payload_for_config(&migrated);
                    assert_eq!(payload["items"][1]["disabled"], json!(disabled));
                    assert_eq!(
                        payload["items"][1]["advanced_auth"],
                        json!({"enabled": false})
                    );
                    assert_eq!(payload["items"][1]["use_auth"], json!(true));
                }
            }
        }
    }

    #[test]
    fn previous_quarantine_recovers_the_host_and_preserves_the_draft() {
        for enabled in [true, false] {
            let original = json!({"host_mappings": [{"host": "old.example.com", "disabled": true,
                "use_auth": true, "advanced_auth": {"enabled": enabled, "policy_recovery_required": true,
                "groups": [{"conditions": [{"target": "source_region", "policy_recovery_required": true}]}]}
            }]});
            let (migrated, runtime) =
                compile_visibility_policy_migration(&original, &json!({"enabled": false})).unwrap();
            let mut expected = original["host_mappings"][0].clone();
            expected["disabled"] = json!(false);
            expected["advanced_auth"]["enabled"] = json!(false);
            expected["advanced_auth"]
                .as_object_mut()
                .unwrap()
                .remove("policy_recovery_required");
            assert_eq!(migrated["host_mappings"][0], expected);
            let payload = proxy_config::build_host_rules_payload_for_config(&migrated);
            assert_eq!(payload["items"][0]["disabled"], json!(false));
            assert_eq!(
                payload["items"][0]["advanced_auth"],
                json!({"enabled": false})
            );
            assert_eq!(
                compile_visibility_policy_migration(&migrated, &runtime).unwrap(),
                (migrated, runtime)
            );
        }
    }

    #[tokio::test]
    async fn auth_deactivation_is_not_persisted_before_gateway_acknowledgement() {
        let (_directory, state) = migration_test_state("http://127.0.0.1:1".to_string()).await;
        state
            .storage
            .store
            .save_config(&json!({
                "run_type": 3,
                "host_mappings": [{"host": "broken.example.com", "target": "http://127.0.0.1:8080",
                    "advanced_auth": {"enabled": true, "groups": [{"conditions": [{
                        "target": "source_ip", "policy_id": "ipset-v2:missing"
                    }]}]}
                }], "visibility_policies": {}
            }))
            .await
            .unwrap();
        let previous = state.storage.store.get_config().await.unwrap();
        // No gateway is listening. Even with an empty policy table, the
        // deactivation must be sent before the migration commits.
        assert!(migrate_visibility_policies_on_boot(&state).await.is_err());
        assert_eq!(state.storage.store.get_config().await.unwrap(), previous);
    }

    #[tokio::test]
    async fn disabled_advanced_auth_policy_is_restored_from_compact_cache_offline() {
        let (_directory, state) = migration_test_state("http://127.0.0.1:1".to_string()).await;
        let policy = compile_ip_set(["203.0.113.0/25", "203.0.113.128/25"]).unwrap();
        state
            .storage
            .store
            .set_json_value(
                "fn_knock:cidr:test-source:cidrs:device-regression",
                &json!({
                    "fnknock_ipset_cache_version": 1,
                    "compiled_policy": policy.to_transport_value(),
                }),
            )
            .await
            .unwrap();
        let previous = json!({
            "host_mappings": [{
                "host": "app.example.com",
                "advanced_auth": {
                    "enabled": false,
                    "groups": [{
                        "id": "group-1",
                        "conditions": [{
                            "id": "condition-1",
                            "target": "source_region",
                            "operator": "in",
                            "unresolved_policy_id": policy.id,
                            "policy_recovery_required": true,
                            "selections": [{
                                "province": "甘肃",
                                "city": "定西",
                                "operator": "移动"
                            }]
                        }]
                    }]
                }
            }],
            "visibility_policies": {}
        });

        let source = restore_referenced_policies(&state, &previous)
            .await
            .unwrap();
        let (migrated, _) =
            compile_visibility_policy_migration(&source, &json!({"enabled": false})).unwrap();
        let condition =
            &migrated["host_mappings"][0]["advanced_auth"]["groups"][0]["conditions"][0];
        let recovered_id = condition["policy_id"].as_str().unwrap();

        assert_eq!(recovered_id, policy.id);
        assert!(condition.get("policy_recovery_required").is_none());
        assert!(condition.get("unresolved_policy_id").is_none());
        assert!(
            CompiledIpSet::from_config_value(
                recovered_id,
                &migrated["visibility_policies"][recovered_id],
            )
            .is_ok()
        );
    }
}
