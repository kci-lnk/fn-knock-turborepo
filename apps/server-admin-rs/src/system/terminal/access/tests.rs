use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use std::time::Duration;
use tower::ServiceExt;

async fn test_state() -> (tempfile::TempDir, AppState) {
    let directory = tempfile::tempdir().unwrap();
    let mut settings = {
        let _environment = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = directory.path().join("data");
    settings.runtime_target = "linux".into();
    settings.gateway_config_dir = directory.path().join("gateway");
    settings.sqlite_path = directory.path().join("test.sqlite3");
    settings.go_backend_grpc_addr = "http://127.0.0.1:1".into();
    settings.internal_rpc_token = "terminal-access-test".into();
    settings.request_timeout = Duration::from_millis(100);
    (directory, AppState::new(settings).await.unwrap())
}

async fn change(state: &AppState, enabled: bool) -> WebTerminalSettings {
    update(
        state,
        WebTerminalSettingsInput {
            enabled,
            revision: settings(state).await.unwrap().revision,
            lan_only: None,
        },
        SettingsOrigin(Origin::Unsupported),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn defaults_and_switch_persist_without_password_fields() {
    let (_directory, state) = test_state().await;
    assert!(settings(&state).await.unwrap().enabled);
    let disabled = change(&state, false).await;
    let restarted = AppState::new(state.settings.clone()).await.unwrap();
    assert!(!settings(&restarted).await.unwrap().enabled);
    let enabled = change(&state, true).await;
    assert_ne!(enabled.revision, disabled.revision);
    let raw = state
        .storage
        .store
        .get_json_value(SETTINGS_KEY)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(raw.as_object().unwrap().len(), 2);
    assert!(raw.get("password").is_none());
    assert!(
        update(
            &state,
            WebTerminalSettingsInput {
                enabled: false,
                revision: disabled.revision,
                lan_only: None,
            },
            SettingsOrigin(Origin::Unsupported)
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn legacy_password_is_ignored_and_removed_without_changing_the_switch() {
    let (_directory, state) = test_state().await;
    let router = crate::terminal::terminal_routes().with_state(state.clone());
    for enabled in [false, true] {
        state.storage.store.set_json_value(SETTINGS_KEY, &serde_json::json!({"enabled": enabled, "revision": "legacy", "password": {"hash": "obsolete"}})).await.unwrap();
        state
            .storage
            .store
            .set_string_value_with_optional_ttl(
                "fn_knock:terminal:access-grant:legacy",
                "obsolete",
                None,
            )
            .await
            .unwrap();
        // An old hash, even if invalid, no longer gates terminal requests.
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/admin/terminal/targets")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if enabled {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );
        cleanup_retired_password(&state).await.unwrap();
        let raw = state
            .storage
            .store
            .get_json_value(SETTINGS_KEY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            raw,
            serde_json::json!({"enabled": enabled, "revision": "legacy"})
        );
        assert!(
            state
                .storage
                .store
                .scan_keys("fn_knock:terminal:access-grant:", 200)
                .await
                .unwrap()
                .is_empty()
        );
    }
    for (method, path) in [
        ("GET", "/api/admin/terminal/access"),
        ("POST", "/api/admin/terminal/access/verify"),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn every_business_endpoint_enforces_the_switch_before_processing_input() {
    let (_directory, state) = test_state().await;
    change(&state, false).await;
    let document = super::super::http::routes().into_openapi();
    let router = crate::terminal::terminal_routes().with_state(state.clone());
    let paths = serde_json::to_value(&document).unwrap();
    for (path, item) in paths["paths"].as_object().unwrap() {
        if path.ends_with("/settings") {
            continue;
        }
        for method in item.as_object().unwrap().keys() {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method.to_uppercase().as_str())
                        .uri(path.replace("{id}", "00000000-0000-0000-0000-000000000001"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
            let body: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(body["errorCode"], "feature_disabled", "{method} {path}");
        }
    }
    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/admin/terminal/settings")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn disabling_waits_for_inflight_creation_then_ends_every_session() {
    use super::super::{
        domain::{CreateSessionInput, LocalTerminalSettingsInput},
        service,
    };
    let (_directory, state) = test_state().await;
    service::update_local_terminal(
        &state,
        LocalTerminalSettingsInput {
            enabled: true,
            revision: 0,
            acknowledge_risk: true,
        },
        false,
        None,
    )
    .await
    .unwrap();
    let (mut parts, _) = Request::builder().body(()).unwrap().into_parts();
    let access = TerminalAccess::from_request_parts(&mut parts, &state)
        .await
        .unwrap();
    let mut update_request = Box::pin(update(
        &state,
        WebTerminalSettingsInput {
            enabled: false,
            revision: settings(&state).await.unwrap().revision,
            lan_only: None,
        },
        SettingsOrigin(Origin::Unsupported),
    ));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(update_request.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    service::create_local_session(
        &state,
        CreateSessionInput {
            persistent: None,
            page_id: None,
            cols: Some(80),
            rows: Some(24),
            title: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(state.terminal.list().await.sessions.len(), 1);
    drop(access);
    assert!(!update_request.await.unwrap().enabled);
    assert!(state.terminal.list().await.sessions.is_empty());
    assert!(
        TerminalAccess::from_request_parts(&mut parts, &state)
            .await
            .is_err()
    );
    assert!(
        service::local_terminal_status(&state)
            .await
            .unwrap()
            .enabled
    );
}

#[cfg(unix)]
#[tokio::test]
async fn accepted_disable_finishes_after_the_http_request_is_cancelled() {
    use super::super::{
        domain::{CreateSessionInput, LocalTerminalSettingsInput},
        service,
    };
    let (_directory, state) = test_state().await;
    service::update_local_terminal(
        &state,
        LocalTerminalSettingsInput {
            enabled: true,
            revision: 0,
            acknowledge_risk: true,
        },
        false,
        None,
    )
    .await
    .unwrap();
    service::create_local_session(
        &state,
        CreateSessionInput {
            persistent: None,
            page_id: None,
            cols: Some(80),
            rows: Some(24),
            title: None,
        },
    )
    .await
    .unwrap();
    let mut request = Box::pin(update(
        &state,
        WebTerminalSettingsInput {
            enabled: false,
            revision: settings(&state).await.unwrap().revision,
            lan_only: None,
        },
        SettingsOrigin(Origin::Unsupported),
    ));
    // Dispatch the owned operation, then simulate the client dropping its response.
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(request.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(request);
    let _guard = state.terminal.access.policy.read().await;
    assert!(!settings(&state).await.unwrap().enabled);
    assert!(state.terminal.list().await.sessions.is_empty());
}

#[cfg(unix)]
mod cgi;

async fn set_lan(
    state: &AppState,
    value: Option<bool>,
    origin: Origin,
) -> TerminalResult<WebTerminalSettings> {
    let current = settings(state).await?;
    update(
        state,
        WebTerminalSettingsInput {
            enabled: current.enabled,
            revision: current.revision,
            lan_only: value,
        },
        SettingsOrigin(origin),
    )
    .await
}

#[tokio::test]
async fn lan_only_is_local_to_this_installation_and_legacy_clients_cannot_relax_it() {
    let (_dir, state) = test_state().await;
    assert_eq!(
        set_lan(&state, Some(true), Origin::Unknown)
            .await
            .unwrap_err()
            .code,
        TerminalErrorCode::TerminalLanRequired
    );
    let saved = set_lan(&state, Some(true), Origin::LocalTest)
        .await
        .unwrap();
    assert_ne!(saved.revision, "initial");
    assert_eq!(saved.lan_only, Some(true));
    assert!(set_lan(&state, Some(false), Origin::Unknown).await.is_err());
    assert_eq!(
        set_lan(&state, None, Origin::LocalTest)
            .await
            .unwrap()
            .lan_only,
        Some(true)
    );
    let mut entries = vec![
        serde_json::json!({"key":SETTINGS_KEY,"type":"string","ttl_ms":1,"value":r#"{"enabled":false,"revision":"old"}"#}),
    ];
    {
        let _guard = maintenance_guard(&state).await;
        preserve_on_import(&state, &mut entries).await.unwrap();
        assert!(entries[0]["ttl_ms"].is_null());
        state
            .storage
            .store
            .replace_backup_entries_by_prefix("fn_knock:", &entries, 100)
            .await
            .unwrap();
        let restored = settings(&state).await.unwrap();
        assert!(restored.lan_only && !restored.enabled);
        assert_ne!(restored.revision, saved.revision);
        let mut empty = Vec::new();
        preserve_on_import(&state, &mut empty).await.unwrap();
        assert_eq!(empty.len(), 1);
        clear_preserving_policy(&state).await.unwrap();
    }
    let restarted = AppState::new(state.settings.clone()).await.unwrap();
    assert!(settings(&restarted).await.unwrap().lan_only);
    assert_eq!(
        set_lan(&restarted, Some(false), Origin::LocalTest)
            .await
            .unwrap()
            .lan_only,
        Some(false)
    );
    restarted
        .storage
        .store
        .set_string_value(SETTINGS_KEY, "{broken")
        .await
        .unwrap();
    assert!(settings(&restarted).await.is_err());
}

#[tokio::test]
async fn lan_denial_covers_settings_and_every_terminal_method_even_with_forwarding_headers() {
    let (_directory, base) = test_state().await;
    let mut config = base.settings.clone();
    config.runtime_target = "fpk".into();
    let state = AppState::new(config).await.unwrap();
    set_lan(&state, Some(true), Origin::LocalTest)
        .await
        .unwrap();
    let router = crate::terminal::terminal_routes().with_state(state);
    let doc = serde_json::to_value(super::super::http::routes().into_openapi()).unwrap();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            let request = Request::builder()
                .method(method.to_uppercase().as_str())
                .uri(path.replace("{id}", "00000000-0000-0000-0000-000000000001"))
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:3000".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .header("x-real-ip", "192.168.31.21")
                .header("x-forwarded-for", "192.168.31.21")
                .body(Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
            let body: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(body["errorCode"], "terminal_lan_required");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn fnos_cgi_only_uses_the_app_owned_socket() {
    use tokio::process::Command;
    for (target, script) in [
        (
            "fpk",
            include_str!("../../../../../fn-knock/app/ui/index.cgi"),
        ),
        (
            "fpk-lite",
            include_str!("../../../../../fn-knock-lite/app/ui/index.cgi"),
        ),
    ] {
        let (_dir, base) = test_state().await;
        let mut config = base.settings.clone();
        config.runtime_target = target.into();
        let state = AppState::new(config).await.unwrap();
        std::fs::create_dir_all(&state.settings.data_dir).unwrap();
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = http.local_addr().unwrap().port();
        let app = crate::terminal::terminal_routes().with_state(state.clone());
        let shutdown = state.shutdown.clone();
        state.spawn_background("test-terminal-http", async move {
            axum::serve(http, app)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
                .unwrap();
        });
        super::super::cgi::start(&state);
        assert!(
            state
                .settings
                .data_dir
                .join("terminal-cgi/peer.sock")
                .exists()
        );
        let peer = std::env::var("FN_KNOCK_TEST_LAN_PEER").ok();
        let trusted = peer.as_deref().unwrap_or("203.0.113.10");
        let request = |addr: &str, method: &str, body: String| {
            let mut cmd = Command::new("sh");
            cmd.arg("-c")
                .arg(script)
                .env_clear()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("ADMIN_TARGET_PORT", port.to_string())
                .env("TRIM_PKGVAR", &state.settings.data_dir)
                .env(
                    "REQUEST_URI",
                    "/cgi/ThirdParty/fn-knock/index.cgi/api/admin/terminal/settings",
                )
                .env("REQUEST_METHOD", method)
                .env("REMOTE_ADDR", addr)
                .env("HTTP_X_FORWARDED_FOR", trusted)
                .env("HTTP_X_REAL_IP", trusted)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped());
            async move {
                use tokio::io::AsyncWriteExt;
                let mut child = cmd.spawn().unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(body.as_bytes())
                    .await
                    .unwrap();
                let output = child.wait_with_output().await.unwrap();
                let result = String::from_utf8(output.stdout).unwrap();
                serde_json::from_str::<serde_json::Value>(result.split_once("\r\n\r\n").unwrap().1)
                    .unwrap_or_else(|_| panic!("{result}"))
            }
        };
        for addr in ["@", "", "127.0.0.1", "::1", "203.0.113.10"] {
            let result = request(addr, "GET", String::new()).await;
            assert_eq!(
                result["data"]["canChangeLanOnly"], false,
                "{target} {addr} {result}"
            );
            assert_eq!(
                result["data"]["lanSourceUnavailable"],
                addr != "203.0.113.10"
            );
        }
        let enable = r#"{"enabled":true,"revision":"initial","lanOnly":true}"#;
        for addr in ["@", "", "127.0.0.1", "203.0.113.10"] {
            assert_eq!(
                request(addr, "PATCH", enable.into()).await["errorCode"],
                "terminal_lan_required"
            );
        }
        if peer.is_some() {
            let result = request(trusted, "GET", String::new()).await;
            assert_eq!(
                result["data"]["canChangeLanOnly"], true,
                "{target} {result}"
            );
            let changed = request(trusted, "PATCH", enable.into()).await;
            assert_eq!(changed["data"]["lanOnly"], true, "{target} {changed}");
            for addr in ["@", "203.0.113.10"] {
                let result = request(addr, "GET", String::new()).await;
                assert_eq!(result["errorCode"], "terminal_lan_required");
            }
            let body = serde_json::json!({
                "enabled":true,"revision":changed["data"]["revision"],"lanOnly":false
            })
            .to_string();
            assert_eq!(
                request("@", "PATCH", body.clone()).await["errorCode"],
                "terminal_lan_required"
            );
            assert_eq!(
                request(trusted, "PATCH", body).await["data"]["lanOnly"],
                false
            );
        }
        let socket = state.settings.data_dir.join("terminal-cgi/peer.sock");
        // A missing private channel must never grant privilege over TCP.
        std::fs::remove_file(&socket).unwrap();
        assert_eq!(
            request("192.168.31.21", "GET", String::new()).await["data"]["lanSourceUnavailable"],
            true
        );
        state.shutdown.cancel();
        state
            .shutdown_background_tasks(Duration::from_secs(2))
            .await;
    }
}
