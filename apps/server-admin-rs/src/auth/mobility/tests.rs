use super::trusted_sync::refresh_proxy_session_binding;
use super::*;

#[test]
fn auth_credential_settings_runtime_normalizes_like_node() {
    let settings = AuthCredentialSettings::from_config(&json!({
        "subdomain_mode": { "auto_add_whitelist_on_login": false },
        "auth_credential_settings": {
            "session_ttl_seconds": "59.8",
            "remember_me_ttl_seconds": "10",
            "post_login_ip_grant_ttl_seconds": "10",
            "session_ip_mobility_window_seconds": "90000"
        }
    }));
    assert_eq!(settings.session_ttl_seconds, 60);
    assert_eq!(settings.remember_me_ttl_seconds, 60);
    assert_eq!(settings.post_login_ip_grant_mode, "disabled");
    assert_eq!(
        settings.post_login_ip_grant_ttl_seconds,
        DEFAULT_POST_LOGIN_IP_GRANT_TTL_SECONDS
    );
    assert_eq!(settings.session_ip_mobility_window_seconds, 86_400);

    let custom = AuthCredentialSettings::from_raw(&json!({
        "session_ttl_seconds": 120,
        "remember_me_ttl_seconds": 240,
        "post_login_ip_grant_mode": "custom",
        "post_login_ip_grant_ttl_seconds": 3.5,
        "session_ip_mobility_window_seconds": "30"
    }));
    assert_eq!(custom.post_login_ip_grant_mode, "custom");
    assert_eq!(custom.post_login_ip_grant_ttl_seconds, 60);
    assert_eq!(custom.session_ip_mobility_window_seconds, 60);
}

#[test]
fn stream_access_grant_follows_ip_grant_policy_and_credential_scope() {
    let session_expires_at = time_utils::iso_after_seconds(3600);
    let all_access = json!({ "mode": "all", "hosts": [], "streams": [] });
    let selected_stream = json!({
        "mode": "custom",
        "hosts": [],
        "streams": [{ "protocol": "tcp", "listen_port": 2222 }]
    });
    let host_only = json!({
        "mode": "custom",
        "hosts": ["app.example.com"],
        "streams": []
    });

    let disabled = AuthCredentialSettings::from_raw(&json!({
        "post_login_ip_grant_mode": "disabled"
    }));
    assert_eq!(
        stream_access_expires_at(&disabled, &session_expires_at, &all_access),
        None
    );

    let follow_session = AuthCredentialSettings::from_raw(&json!({
        "post_login_ip_grant_mode": "follow_session"
    }));
    assert_eq!(
        stream_access_expires_at(&follow_session, &session_expires_at, &selected_stream),
        Some(session_expires_at.clone())
    );
    assert_eq!(
        stream_access_expires_at(&follow_session, &session_expires_at, &host_only),
        None
    );

    let custom = AuthCredentialSettings::from_raw(&json!({
        "post_login_ip_grant_mode": "custom",
        "post_login_ip_grant_ttl_seconds": 60
    }));
    let custom_expiry = stream_access_expires_at(&custom, &session_expires_at, &all_access)
        .and_then(|value| time_utils::parse_iso_ms(&value))
        .expect("custom stream expiry");
    let remaining_seconds = custom_expiry.saturating_sub(time_utils::now_ms()) / 1000;
    assert!((59..=60).contains(&remaining_seconds));
}

#[test]
fn mobility_binding_builder_preserves_and_clears_node_fields() {
    let original = json!({
        "createdAt": "2026-01-01T00:00:00.000Z",
        "ownerSessionId": "old-session",
        "whitelistRecordId": "old-whitelist",
        "custom": true
    });

    let owned = build_or_update_mobility_binding(
        Some(original),
        "fnos-token",
        "secret-token",
        "203.0.113.10",
        Some(1_800_000_000),
        Some("session-1"),
        Some("whitelist-1".to_string()),
    );

    assert_eq!(owned.get("version").and_then(Value::as_i64), Some(1));
    assert_eq!(
        owned.get("subjectType").and_then(Value::as_str),
        Some("fnos-token")
    );
    let expected_hash = auth_mobility_subject_hash("fnos-token", "secret-token");
    assert_eq!(
        owned.get("subjectHash").and_then(Value::as_str),
        Some(expected_hash.as_str())
    );
    assert_eq!(
        owned.get("currentIp").and_then(Value::as_str),
        Some("203.0.113.10")
    );
    assert_eq!(
        owned.get("expireAt").and_then(Value::as_i64),
        Some(1_800_000_000)
    );
    assert_eq!(
        owned.get("ownerSessionId").and_then(Value::as_str),
        Some("session-1")
    );
    assert_eq!(
        owned.get("whitelistRecordId").and_then(Value::as_str),
        Some("whitelist-1")
    );
    assert_eq!(
        owned.get("createdAt").and_then(Value::as_str),
        Some("2026-01-01T00:00:00.000Z")
    );
    assert_eq!(owned.get("custom").and_then(Value::as_bool), Some(true));
    assert!(owned.get("lastSeenAt").and_then(Value::as_str).is_some());

    let cleared = build_or_update_mobility_binding(
        Some(owned),
        "fnos-token",
        "secret-token",
        "203.0.113.11",
        None,
        None,
        None,
    );
    assert!(cleared.get("ownerSessionId").is_none());
    assert!(cleared.get("whitelistRecordId").is_none());
    assert!(cleared.get("expireAt").is_some_and(Value::is_null));
    assert_eq!(
        cleared.get("createdAt").and_then(Value::as_str),
        Some("2026-01-01T00:00:00.000Z")
    );

    let mut orphaned = cleared;
    clear_binding_owner_session(&mut orphaned);
    set_binding_last_seen(&mut orphaned);
    assert!(orphaned.get("ownerSessionId").is_none());
    assert!(orphaned.get("lastSeenAt").and_then(Value::as_str).is_some());
}

#[test]
fn mobility_touch_debounce_requires_same_live_owner_and_ip() {
    let binding = json!({
        "ownerSessionId": "session-1",
        "currentIp": "203.0.113.10",
        "lastSeenAt": "2027-01-15T08:00:00Z"
    });
    let last_seen = parse_iso_unix(binding.get("lastSeenAt").and_then(Value::as_str))
        .expect("valid test timestamp");

    assert!(mobility_touch_is_fresh(last_seen, last_seen + 29, 30));
    assert!(!mobility_touch_is_fresh(last_seen, last_seen + 30, 30));
    assert!(!mobility_touch_is_fresh(last_seen, last_seen - 1, 30));
    assert!(mobility_binding_touch_is_fresh(
        &binding,
        "203.0.113.10",
        "session-1",
        last_seen + 29,
    ));
    assert!(!mobility_binding_touch_is_fresh(
        &binding,
        "203.0.113.11",
        "session-1",
        last_seen + 29,
    ));
    assert!(!mobility_binding_touch_is_fresh(
        &binding,
        "203.0.113.10",
        "revoked-owner",
        last_seen + 29,
    ));
}

#[test]
fn active_ip_parser_exposes_persisted_last_seen_for_debounce() {
    let parsed = parse_active_ip_detail(json!({
        "ip": "203.0.113.10",
        "firstSeenAt": 100,
        "lastSeenAt": 120,
        "whitelistRecordId": "whitelist-1"
    }))
    .expect("active IP detail");

    assert_eq!(parsed.first_seen_at, 100);
    assert_eq!(parsed.last_seen_at, 120);
    assert_eq!(parsed.whitelist_record_id.as_deref(), Some("whitelist-1"));
}

#[tokio::test]
async fn canceled_session_mutation_owner_releases_its_lease_promptly() {
    let (_directory, state) = mobility_test_state("canceled-mutation-owner").await;
    let task_state = state.clone();
    let (acquired_tx, acquired_rx) = tokio::sync::oneshot::channel();
    let owner = tokio::spawn(async move {
        let lease =
            acquire_auth_mobility_session_mutation_lease(&task_state, "canceled-mutation-session")
                .await
                .expect("mutation lease lookup")
                .expect("mutation lease");
        acquired_tx.send(()).expect("signal acquired lease");
        std::future::pending::<()>().await;
        drop(lease);
    });
    acquired_rx.await.expect("owner acquired lease");
    owner.abort();
    let _ = owner.await;

    let replacement = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        acquire_auth_mobility_session_mutation_lease(&state, "canceled-mutation-session"),
    )
    .await
    .expect("dropped lease should not wait for its 120 second TTL")
    .expect("replacement lease lookup")
    .expect("replacement lease");
    replacement
        .release()
        .await
        .expect("release replacement lease");
}

#[tokio::test]
async fn independent_session_writers_do_not_submit_sqlite_lock_writes() {
    let (_directory, state) = mobility_test_state("independent-session-gates").await;
    let database = tokio_rusqlite::rusqlite::Connection::open(&state.settings.sqlite_path).unwrap();
    database.execute_batch("BEGIN IMMEDIATE").unwrap();
    let result = time::timeout(std::time::Duration::from_millis(500), async {
        let _a = acquire_auth_mobility_session_mutation_lease(&state, "a")
            .await
            .unwrap()
            .unwrap();
        let _b = acquire_auth_mobility_session_mutation_lease(&state, "b")
            .await
            .unwrap()
            .unwrap();
        assert!(
            acquire_auth_mobility_session_mutation_lease_until(
                &state,
                "a",
                time::Instant::now() + std::time::Duration::from_millis(10)
            )
            .await
            .unwrap()
            .is_none()
        );
    })
    .await;
    database.execute_batch("ROLLBACK").unwrap();
    result.expect("session coordination must not submit SQLite writes");
}

#[tokio::test]
async fn canceled_session_lock_waiter_preserves_current_owner() {
    let (_directory, state) = mobility_test_state("canceled-lock-waiter").await;
    let owner = acquire_auth_mobility_session_mutation_lease(&state, "shared-session")
        .await
        .unwrap()
        .unwrap();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(30),
            acquire_auth_mobility_session_mutation_lease(&state, "shared-session"),
        )
        .await
        .is_err()
    );
    // Give the ownership-checked cleanup a chance to run, then verify the
    // original owner can still renew and release its lease.
    tokio::task::yield_now().await;
    assert!(owner.ensure_valid().await.unwrap());
    assert!(owner.release().await.unwrap());
}

#[tokio::test]
async fn session_lock_does_not_acquire_after_its_deadline() {
    let (_directory, state) = mobility_test_state("expired-lock-deadline").await;
    let result = acquire_auth_mobility_session_mutation_lease_until(
        &state,
        "expired-budget",
        time::Instant::now() - std::time::Duration::from_millis(1),
    )
    .await
    .unwrap();
    assert!(result.is_none());
    assert!(
        state
            .storage
            .store
            .get_json_value(&crate::auth_mobility_keys::session_mutation_lock_key(
                "expired-budget"
            ))
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn session_ip_match_uses_normalized_addresses_and_rejects_empty_values() {
    let mut session = test_browser_session("[2001:db8::10]");
    assert!(session_ip_matches(&session, "2001:db8::10"));
    assert!(!session_ip_matches(&session, "2001:db8::11"));
    assert!(!session_ip_matches(&session, "127.0.0.1"));
    assert!(!session_ip_matches(&session, "::1"));
    assert!(!session_ip_matches(&session, "localhost"));
    assert!(!session_ip_matches(&session, ":::1"));

    let loopback_session = test_browser_session("127.0.0.1");
    assert!(!session_ip_matches(&loopback_session, "127.0.0.1"));

    session.ip.clear();
    assert!(!session_ip_matches(&session, ""));
}

#[tokio::test]
async fn loopback_and_invalid_login_sources_are_stored_as_unknown_without_ip_grants() {
    let (_directory, state) = mobility_test_state("loopback-login").await;
    let config = state
        .storage
        .store
        .get_config()
        .await
        .expect("current config");

    for (index, client_ip) in [
        "127.0.0.1",
        "::1",
        "localhost",
        ":::1",
        "not-an-ip",
        "0.0.0.0",
        "::",
        "224.0.0.1",
        "ff02::1",
    ]
    .into_iter()
    .enumerate()
    {
        let created = create_login_session(
            &state,
            &config,
            CreateLoginSessionInput {
                auth_method: "TOTP".to_string(),
                auth_provider_name: None,
                credential_id: format!("loopback-totp-{index}"),
                credential_name: "TOTP".to_string(),
                totp_id: format!("loopback-totp-{index}"),
                linked_totp_name: None,
                totp_credential: None,
                client_ip: client_ip.to_string(),
                user_agent: "loopback-login-test".to_string(),
                remember_me: false,
            },
        )
        .await
        .expect("loopback login session");

        assert_eq!(created.grant_type, "browser_session");
        assert!(created.whitelist_record_id.is_none());
        assert!(created.post_login_ip_grant_mode.is_none());
        let stored_session = state
            .storage
            .store
            .get_session(&created.session_id)
            .await
            .expect("session lookup")
            .expect("stored loopback login session");
        assert_eq!(stored_session.ip, "unknown");
        assert!(stored_session.ip_location.is_none());
        assert!(
            state
                .storage
                .store
                .get_auth_mobility_binding("proxy-session", &created.session_id)
                .await
                .expect("binding lookup")
                .is_none(),
            "loopback login unexpectedly created an IP binding for {client_ip}"
        );
    }
}

#[tokio::test]
async fn loopback_session_refresh_does_not_drift_session_or_binding() {
    let (_directory, state) = mobility_test_state("loopback-session-refresh").await;
    let mut config = state
        .storage
        .store
        .get_config()
        .await
        .expect("current config");
    config.as_object_mut().expect("config object").insert(
        "auth_credential_settings".to_string(),
        json!({
            "session_ip_mobility_enabled": false,
            "session_ip_mobility_window_seconds": 1200,
            "post_login_ip_grant_mode": "follow_session"
        }),
    );
    state
        .storage
        .store
        .save_config(&config)
        .await
        .expect("single-IP mobility config");

    let session_id = "loopback-refresh-session";
    let public_ip = "2408:8469:420:48ee:8dd4:d901:87ec:f2e0";
    let session = test_browser_session(public_ip);
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");
    let binding = build_or_update_mobility_binding(
        None,
        "proxy-session",
        session_id,
        public_ip,
        parse_iso_unix(session.expires_at.as_deref()),
        Some(session_id),
        None,
    );
    state
        .storage
        .store
        .save_auth_mobility_binding_with_ttl("proxy-session", session_id, &binding, 3600)
        .await
        .expect("binding");

    for client_ip in [
        "127.0.0.1",
        "::1",
        "localhost",
        ":::1",
        "not-an-ip",
        "0.0.0.0",
        "::",
        "224.0.0.1",
        "ff02::1",
    ] {
        sync_trusted_request(
            &state,
            client_ip,
            AuthMobilityRestoreIdentity {
                session_id: Some(session_id),
                ..Default::default()
            },
        )
        .await
        .expect("ignore loopback session refresh");
    }

    let stored_session = state
        .storage
        .store
        .get_session(session_id)
        .await
        .expect("session lookup")
        .expect("live session");
    assert_eq!(stored_session.ip, public_ip);
    let stored_binding = state
        .storage
        .store
        .get_auth_mobility_binding("proxy-session", session_id)
        .await
        .expect("binding lookup")
        .expect("live binding");
    assert_eq!(
        stored_binding.get("currentIp").and_then(Value::as_str),
        Some(public_ip)
    );

    let drift_events = state
        .storage
        .store
        .list_system_events(
            1,
            100,
            "",
            Some("FN_EVENT_AUTH_SESSION_IP_DRIFT"),
            None,
            None,
        )
        .await
        .expect("drift event lookup");
    assert_eq!(drift_events.get("total").and_then(Value::as_i64), Some(0));
}

#[tokio::test]
async fn valid_remote_refresh_repairs_legacy_loopback_session_without_drift_event() {
    let (_directory, state) = mobility_test_state("legacy-loopback-repair").await;
    let mut config = state
        .storage
        .store
        .get_config()
        .await
        .expect("current config");
    config.as_object_mut().expect("config object").insert(
        "auth_credential_settings".to_string(),
        json!({
            "session_ip_mobility_enabled": false,
            "post_login_ip_grant_mode": "follow_session"
        }),
    );
    state
        .storage
        .store
        .save_config(&config)
        .await
        .expect("single-IP mobility config");

    let session_id = "legacy-loopback-session";
    state
        .storage
        .store
        .add_session(session_id, &test_browser_session("127.0.0.1"), 3600)
        .await
        .expect("legacy loopback session");

    let public_ip = "2408:8469:420:48ee:8dd4:d901:87ec:f2e0";
    let repaired = sync_browser_session_ip(&state, session_id, public_ip, "browser-session")
        .await
        .expect("repair legacy loopback session")
        .expect("live repaired session");
    assert_eq!(repaired.ip, public_ip);
    assert_eq!(
        state
            .storage
            .store
            .get_session(session_id)
            .await
            .expect("session lookup")
            .expect("stored repaired session")
            .ip,
        public_ip
    );

    let drift_events = state
        .storage
        .store
        .list_system_events(
            1,
            100,
            "",
            Some("FN_EVENT_AUTH_SESSION_IP_DRIFT"),
            None,
            None,
        )
        .await
        .expect("drift event lookup");
    assert_eq!(drift_events.get("total").and_then(Value::as_i64), Some(0));
}

#[tokio::test]
async fn repeated_same_session_ip_does_not_commit_storage_writes() {
    let directory = tempfile::tempdir().expect("temporary auth database");
    let sqlite_path = directory.path().join("fn-knock.sqlite3");
    let mut settings = {
        let _environment = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = directory.path().join("data");
    settings.gateway_config_dir = directory.path().join("gateway");
    settings.sqlite_path = sqlite_path.clone();
    settings.internal_rpc_token = "auth-hotpath-test".to_string();
    let state = AppState::new(settings).await.expect("auth test state");
    state
        .storage
        .store
        .save_config(&json!({
            "auth_credential_settings": {
                "session_ip_mobility_enabled": true,
                "session_ip_mobility_window_seconds": 1200
            }
        }))
        .await
        .expect("mobility config");

    let mut session = test_browser_session("203.0.113.10");
    session.ip_location = Some("test-location".to_string());
    session.expires_at = Some(time_utils::iso_after_seconds(3600));
    state
        .storage
        .store
        .add_session("session-1", &session, 3600)
        .await
        .expect("session");

    let updated = sync_browser_session_ip_with_session(
        &state,
        "session-1",
        &session,
        "203.0.113.10",
        "browser-session",
    )
    .await
    .expect("initial active-IP touch")
    .expect("session remains live");
    let observer = tokio_rusqlite::Connection::open(&sqlite_path)
        .await
        .expect("observer connection");
    let before = sqlite_data_version(&observer).await;

    for _ in 0..32 {
        let result = sync_browser_session_ip_with_session(
            &state,
            "session-1",
            &updated,
            "203.0.113.10",
            "browser-session",
        )
        .await
        .expect("coalesced active-IP touch");
        assert!(result.is_some());
    }

    assert_eq!(sqlite_data_version(&observer).await, before);

    let mut control_update = Map::new();
    control_update.insert(
        "userAgent".to_string(),
        Value::String("observer-control-write".to_string()),
    );
    state
        .storage
        .store
        .update_session_value("session-1", control_update)
        .await
        .expect("control storage write");
    assert_ne!(sqlite_data_version(&observer).await, before);
}

#[tokio::test]
async fn revoked_borrowed_session_cannot_recreate_active_ip_or_whitelist() {
    let directory = tempfile::tempdir().expect("temporary auth database");
    let mut settings = {
        let _environment = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = directory.path().join("data");
    settings.gateway_config_dir = directory.path().join("gateway");
    settings.sqlite_path = directory.path().join("fn-knock.sqlite3");
    settings.internal_rpc_token = "auth-revocation-race-test".to_string();
    let state = AppState::new(settings).await.expect("auth test state");
    state
        .storage
        .store
        .save_config(&json!({
            "auth_credential_settings": {
                "session_ip_mobility_enabled": true,
                "session_ip_mobility_window_seconds": 1200,
                "post_login_ip_grant_mode": "follow_session"
            }
        }))
        .await
        .expect("mobility config");

    let mut stale_session = test_browser_session("203.0.113.10");
    stale_session.grant_type = Some("login_ip_grant".to_string());
    stale_session.post_login_ip_grant_mode = Some("follow_session".to_string());
    stale_session.comment = Some("Automatically authorized after sign-in".to_string());
    state
        .storage
        .store
        .add_session("revoked-session", &stale_session, 3600)
        .await
        .expect("session");

    // Models logout after preflight captured stale_session but before activity
    // synchronization reaches its write path.
    destroy_session(&state, "revoked-session")
        .await
        .expect("revoke session");
    let result = sync_browser_session_ip_with_session(
        &state,
        "revoked-session",
        &stale_session,
        "203.0.113.10",
        "browser-session",
    )
    .await
    .expect("revoked sync is handled");

    assert!(result.is_none());
    assert!(
        state
            .storage
            .store
            .get_session("revoked-session")
            .await
            .expect("session lookup")
            .is_none()
    );
    assert!(
        state
            .storage
            .store
            .get_auth_mobility_active_ip_detail("revoked-session", "203.0.113.10")
            .await
            .expect("active IP lookup")
            .is_none()
    );
    assert!(
        state
            .storage
            .store
            .list_whitelist_records()
            .await
            .expect("whitelist lookup")
            .is_empty()
    );

    state
        .storage
        .store
        .add_session("revoked-update-session", &stale_session, 3600)
        .await
        .expect("second session");
    destroy_session(&state, "revoked-update-session")
        .await
        .expect("revoke second session");
    let update_result = sync_browser_session_ip_with_session(
        &state,
        "revoked-update-session",
        &stale_session,
        "203.0.113.11",
        "browser-session",
    )
    .await
    .expect("revoked update is handled");
    assert!(update_result.is_none());
    assert!(
        state
            .storage
            .store
            .get_auth_mobility_active_ip_detail("revoked-update-session", "203.0.113.11")
            .await
            .expect("second active IP lookup")
            .is_none()
    );
}

#[tokio::test]
async fn concurrent_first_fragments_create_one_follow_session_whitelist() {
    let (_directory, state) = mobility_test_state("first-fragment-race").await;
    let session_id = "first-fragment-session";
    let client_ip = "203.0.113.40";
    let mut session = test_browser_session(client_ip);
    session.grant_type = Some("login_ip_grant".to_string());
    session.post_login_ip_grant_mode = Some("follow_session".to_string());
    session.comment = Some("Automatically authorized after sign-in".to_string());
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");

    const FRAGMENTS: usize = 12;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(FRAGMENTS + 1));
    let mut tasks = Vec::new();
    for _ in 0..FRAGMENTS {
        let task_state = state.clone();
        let task_barrier = std::sync::Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            task_barrier.wait().await;
            sync_browser_session_ip(
                &task_state,
                session_id,
                client_ip,
                "concurrent-first-fragment",
            )
            .await
        }));
    }
    barrier.wait().await;
    for task in tasks {
        assert!(
            task.await
                .expect("fragment task")
                .expect("fragment sync")
                .is_some()
        );
    }

    let records = state
        .storage
        .store
        .list_whitelist_records()
        .await
        .expect("whitelist records");
    assert_eq!(records.len(), 1, "parallel first use leaked an orphan");
    let detail = state
        .storage
        .store
        .get_auth_mobility_active_ip_detail(session_id, client_ip)
        .await
        .expect("active detail")
        .expect("active detail exists");
    assert_eq!(
        detail.get("whitelistRecordId").and_then(Value::as_str),
        Some(records[0].id.as_str())
    );
}

#[tokio::test]
async fn concurrent_logout_is_a_barrier_for_active_whitelist_and_bindings() {
    let (_directory, state) = mobility_test_state("logout-race").await;
    let session_id = "logout-race-session";
    let initial_ip = "203.0.113.50";
    let mut session = test_browser_session(initial_ip);
    session.grant_type = Some("login_ip_grant".to_string());
    session.post_login_ip_grant_mode = Some("follow_session".to_string());
    session.comment = Some("Automatically authorized after sign-in".to_string());
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");
    sync_browser_session_ip(&state, session_id, initial_ip, "seed")
        .await
        .expect("seed sync")
        .expect("live seed session");
    let binding = build_or_update_mobility_binding(
        None,
        "fnos-token",
        "logout-race-token",
        initial_ip,
        parse_iso_unix(session.expires_at.as_deref()),
        Some(session_id),
        None,
    );
    assert!(
        state
            .storage
            .store
            .save_auth_mobility_owned_binding(
                "fnos-token",
                "logout-race-token",
                &binding,
                session_id,
                3600,
                Some(3600),
            )
            .await
            .expect("seed binding")
    );

    const WRITERS: usize = 8;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(WRITERS + 2));
    let mut writers = Vec::new();
    for index in 0..WRITERS {
        let task_state = state.clone();
        let task_barrier = std::sync::Arc::clone(&barrier);
        writers.push(tokio::spawn(async move {
            let ip = format!("203.0.113.{}", 60 + index);
            task_barrier.wait().await;
            sync_browser_session_ip(&task_state, session_id, &ip, "logout-race").await
        }));
    }
    let destroy_state = state.clone();
    let destroy_barrier = std::sync::Arc::clone(&barrier);
    let destroyer = tokio::spawn(async move {
        destroy_barrier.wait().await;
        destroy_session(&destroy_state, session_id).await
    });
    barrier.wait().await;
    for writer in writers {
        writer.await.expect("writer task").expect("writer result");
    }
    destroyer
        .await
        .expect("destroy task")
        .expect("destroy result");

    assert!(
        state
            .storage
            .store
            .get_session(session_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        state
            .storage
            .store
            .list_auth_mobility_active_ip_details(session_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        state
            .storage
            .store
            .list_whitelist_records()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        state
            .storage
            .store
            .get_auth_mobility_binding("fnos-token", "logout-race-token")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        state
            .storage
            .store
            .list_auth_mobility_session_binding_keys(session_id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn logout_collects_whitelist_left_pending_before_publication() {
    let (_directory, state) = mobility_test_state("pending-whitelist-cleanup").await;
    let session_id = "pending-whitelist-session";
    let client_ip = "203.0.113.90";
    let session = test_browser_session(client_ip);
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");

    let owner_key = format!("auth-mobility:active-ip:{session_id}:{client_ip}");
    let owner_record_key = crate::whitelist::whitelist_auto_owner_record_key(&owner_key);
    let record_id = "whitelist:pending-crash";
    assert!(
        state
            .storage
            .store
            .add_auth_mobility_pending_whitelist(session_id, record_id, &owner_record_key, 3600,)
            .await
            .expect("pending reverse index")
    );
    let deferred = crate::whitelist::ensure_pending_session_auto_whitelist(
        &state,
        &owner_key,
        client_ip,
        Some(now_seconds() + 3600),
        Some("pending".to_string()),
        None,
        record_id,
    )
    .await
    .expect("pending record");
    assert_eq!(deferred.record.status, "pending");
    assert_eq!(
        state
            .storage
            .store
            .get_whitelist_record(record_id)
            .await
            .unwrap()
            .expect("stored pending record")
            .status,
        "pending"
    );

    destroy_session(&state, session_id)
        .await
        .expect("destroy pending session");
    assert!(
        state
            .storage
            .store
            .get_whitelist_record(record_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        state
            .storage
            .store
            .get_string_value(&owner_record_key)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn failed_authoritative_session_delete_rolls_back_grant_cleanup_for_retry() {
    let (directory, state) = mobility_test_state("retryable-session-delete").await;
    let session_id = "retryable-session";
    let client_ip = "203.0.113.91";
    let session = test_browser_session(client_ip);
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");

    let owner_key = format!("auth-mobility:active-ip:{session_id}:{client_ip}");
    let owner_record_key = crate::whitelist::whitelist_auto_owner_record_key(&owner_key);
    let record_id = "whitelist:retryable-session";
    assert!(
        state
            .storage
            .store
            .add_auth_mobility_pending_whitelist(session_id, record_id, &owner_record_key, 3600,)
            .await
            .expect("pending reverse index")
    );
    let deferred = crate::whitelist::ensure_pending_session_auto_whitelist(
        &state,
        &owner_key,
        client_ip,
        Some(now_seconds() + 3600),
        Some("retryable".to_string()),
        None,
        record_id,
    )
    .await
    .expect("pending record");
    crate::whitelist::publish_deferred_session_auto_whitelist(&state, session_id, deferred)
        .await
        .expect("publish record");

    let sqlite_path = directory.path().join("fn-knock.sqlite3");
    let fault_connection = tokio_rusqlite::Connection::open(&sqlite_path)
        .await
        .expect("fault connection");
    let session_key = crate::auth_session_keys::session_key(session_id);
    fault_connection
        .call(move |connection| {
            connection.execute_batch(&format!(
                r#"
                CREATE TRIGGER fail_retryable_session_delete
                BEFORE DELETE ON kv_keys
                WHEN OLD.key = '{}'
                BEGIN
                    SELECT RAISE(ABORT, 'injected session deletion failure');
                END;
                "#,
                session_key.replace('\'', "''")
            ))
        })
        .await
        .expect("install delete fault");

    assert!(
        destroy_session(&state, session_id).await.is_err(),
        "fault-injected deletion should fail"
    );
    assert!(
        state
            .storage
            .store
            .get_session(session_id)
            .await
            .expect("session lookup")
            .is_some(),
        "the authoritative session must remain enumerable for retry"
    );
    assert!(
        state
            .storage
            .store
            .get_whitelist_record(record_id)
            .await
            .expect("whitelist lookup")
            .is_some(),
        "the grant and session must roll back together"
    );

    fault_connection
        .call(|connection| connection.execute_batch("DROP TRIGGER fail_retryable_session_delete;"))
        .await
        .expect("remove delete fault");
    destroy_session(&state, session_id)
        .await
        .expect("retry session deletion");
    assert!(
        state
            .storage
            .store
            .get_session(session_id)
            .await
            .expect("session lookup after retry")
            .is_none()
    );
}

#[tokio::test]
async fn custom_login_whitelist_is_session_indexed_and_revoked() {
    let (_directory, state) = mobility_test_state("custom-login-index").await;
    let mut config = state
        .storage
        .store
        .get_config()
        .await
        .expect("current config");
    config.as_object_mut().expect("config object").insert(
        "auth_credential_settings".to_string(),
        json!({
            "session_ip_mobility_enabled": false,
            "session_ttl_seconds": 3600,
            "remember_me_ttl_seconds": 3600,
            "post_login_ip_grant_mode": "custom",
            "post_login_ip_grant_ttl_seconds": 600
        }),
    );
    state
        .storage
        .store
        .save_config(&config)
        .await
        .expect("custom config");
    let created = create_login_session(
        &state,
        &config,
        CreateLoginSessionInput {
            auth_method: "TOTP".to_string(),
            auth_provider_name: None,
            credential_id: "totp-1".to_string(),
            credential_name: "TOTP".to_string(),
            totp_id: "totp-1".to_string(),
            linked_totp_name: None,
            totp_credential: None,
            client_ip: "203.0.113.91".to_string(),
            user_agent: "login-test".to_string(),
            remember_me: false,
        },
    )
    .await
    .expect("custom login");
    let record_id = created
        .whitelist_record_id
        .as_deref()
        .expect("custom whitelist ID");
    assert_eq!(
        state
            .storage
            .store
            .get_whitelist_record(record_id)
            .await
            .unwrap()
            .expect("custom whitelist")
            .status,
        "active"
    );

    destroy_session(&state, &created.session_id)
        .await
        .expect("destroy custom login");
    assert!(
        state
            .storage
            .store
            .get_whitelist_record(record_id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn disabled_mobility_same_ip_keeps_session_migration_grant_without_writes() {
    let directory = tempfile::tempdir().expect("temporary auth database");
    let sqlite_path = directory.path().join("fn-knock.sqlite3");
    let mut settings = {
        let _environment = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = directory.path().join("data");
    settings.gateway_config_dir = directory.path().join("gateway");
    settings.sqlite_path = sqlite_path.clone();
    settings.internal_rpc_token = "auth-restore-compat-test".to_string();
    let state = AppState::new(settings).await.expect("auth test state");
    state
        .storage
        .store
        .save_config(&json!({
            "auth_credential_settings": {
                "session_ip_mobility_enabled": false
            }
        }))
        .await
        .expect("mobility config");

    let session_id = "same-ip-session";
    let client_ip = "203.0.113.10";
    let session = test_browser_session(client_ip);
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");
    let whitelist_record = crate::store::WhitelistRecord {
        id: "same-ip-whitelist".to_string(),
        ip: client_ip.to_string(),
        target_type: "ip".to_string(),
        expire_at: Some(now_seconds() + 3600),
        source: "auto".to_string(),
        created_at: now_seconds(),
        status: "active".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    state
        .storage
        .store
        .insert_whitelist_record(&whitelist_record)
        .await
        .expect("whitelist");
    let binding = build_or_update_mobility_binding(
        None,
        "proxy-session",
        session_id,
        client_ip,
        parse_iso_unix(session.expires_at.as_deref()),
        Some(session_id),
        Some(whitelist_record.id.clone()),
    );
    state
        .storage
        .store
        .save_auth_mobility_binding_with_ttl("proxy-session", session_id, &binding, 3600)
        .await
        .expect("binding");

    let observer = tokio_rusqlite::Connection::open(&sqlite_path)
        .await
        .expect("observer connection");
    let before = sqlite_data_version(&observer).await;
    let restored = try_restore_access(
        &state,
        client_ip,
        AuthMobilityRestoreIdentity {
            session_id: Some(session_id),
            ..Default::default()
        },
    )
    .await
    .expect("same-IP restore");

    assert!(restored.success);
    assert_eq!(restored.grant_type, Some("session_migration"));
    assert_eq!(sqlite_data_version(&observer).await, before);
}

#[tokio::test]
async fn concurrent_disabled_mobility_restores_share_one_session_mutation() {
    let directory = tempfile::tempdir().expect("temporary auth database");
    let mut settings = {
        let _environment = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = directory.path().join("data");
    settings.gateway_config_dir = directory.path().join("gateway");
    settings.sqlite_path = directory.path().join("fn-knock.sqlite3");
    settings.internal_rpc_token = "auth-concurrent-restore-test".to_string();
    let state = AppState::new(settings).await.expect("auth test state");
    state
        .storage
        .store
        .save_config(&json!({
            "reverse_proxy_throttle": { "enabled": false },
            "auth_credential_settings": {
                "session_ip_mobility_enabled": false
            }
        }))
        .await
        .expect("mobility config");

    let session_id = "concurrent-restore-session";
    let previous_ip = "203.0.113.10";
    let restored_ip = "198.51.100.77";
    let session = test_browser_session(previous_ip);
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .expect("session");
    let whitelist_record = crate::store::WhitelistRecord {
        id: "concurrent-restore-whitelist".to_string(),
        ip: restored_ip.to_string(),
        target_type: "ip".to_string(),
        expire_at: Some(now_seconds() + 3600),
        source: "auto".to_string(),
        created_at: now_seconds(),
        status: "active".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    state
        .storage
        .store
        .insert_whitelist_record(&whitelist_record)
        .await
        .expect("whitelist");
    let binding = build_or_update_mobility_binding(
        None,
        "proxy-session",
        session_id,
        previous_ip,
        parse_iso_unix(session.expires_at.as_deref()),
        Some(session_id),
        Some(whitelist_record.id.clone()),
    );
    state
        .storage
        .store
        .save_auth_mobility_binding_with_ttl("proxy-session", session_id, &binding, 3600)
        .await
        .expect("binding");

    const REQUESTS: usize = 12;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(REQUESTS + 1));
    let mut tasks = Vec::new();
    for _ in 0..REQUESTS {
        let task_state = state.clone();
        let task_barrier = std::sync::Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            task_barrier.wait().await;
            try_restore_access(
                &task_state,
                restored_ip,
                AuthMobilityRestoreIdentity {
                    session_id: Some(session_id),
                    ..Default::default()
                },
            )
            .await
        }));
    }
    barrier.wait().await;
    for task in tasks {
        let restored = task
            .await
            .expect("restore task")
            .expect("concurrent restore");
        assert!(restored.success);
        assert_eq!(restored.grant_type, Some("session_migration"));
    }

    let stored_session = state
        .storage
        .store
        .get_session(session_id)
        .await
        .expect("session lookup")
        .expect("live session");
    assert_eq!(stored_session.ip, restored_ip);
    let stored_binding = state
        .storage
        .store
        .get_auth_mobility_binding("proxy-session", session_id)
        .await
        .expect("binding lookup")
        .expect("live binding");
    assert_eq!(
        stored_binding.get("currentIp").and_then(Value::as_str),
        Some(restored_ip)
    );
}

fn test_browser_session(ip: &str) -> LoginSession {
    LoginSession {
        totp_id: "totp-1".to_string(),
        method: "TOTP".to_string(),
        credential_id: "totp-1".to_string(),
        credential_name: "TOTP".to_string(),
        linked_totp_name: None,
        access_scopes: None,
        subdomain_access: None,
        grant_type: Some("browser_session".to_string()),
        post_login_ip_grant_mode: None,
        post_login_ip_grant_record_id: None,
        stream_access_expires_at: None,
        sliding_expiration: None,
        browser_cookie_refreshed_at_ms: None,
        comment: None,
        ip: ip.to_string(),
        user_agent: "video-player".to_string(),
        login_time: time_utils::now_iso(),
        expires_at: Some(time_utils::iso_after_seconds(3600)),
        ip_location: None,
    }
}

#[tokio::test]
async fn stable_session_read_paths_work_while_sqlite_writer_is_locked() {
    let (_directory, state) = mobility_test_state("stable-session-read-lock").await;
    let session = test_browser_session("203.0.113.10");
    state
        .storage
        .store
        .add_session("stable", &session, 3600)
        .await
        .unwrap();
    state
        .storage
        .store
        .save_auth_mobility_active_ip_detail(
            "stable",
            &session.ip,
            now_seconds(),
            &json!({"ip":session.ip, "lastSeenAt":now_seconds()}),
            3600,
        )
        .await
        .unwrap();
    let database = tokio_rusqlite::rusqlite::Connection::open(&state.settings.sqlite_path).unwrap();
    database.execute_batch("BEGIN IMMEDIATE").unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_millis(500), async {
        assert!(
            !restore::restore_proxy_session(&state, "stable", &session.ip)
                .await
                .unwrap()
        );
        assert!(
            sync_browser_session_ip_with_session(&state, "stable", &session, &session.ip, "test")
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            list_active_sessions_by_ip(&state, &session.ip)
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .await;
    database.execute_batch("ROLLBACK").unwrap();
    result.expect("stable session reads unexpectedly needed SQLite's writer");
}

#[tokio::test]
async fn sliding_renewal_keeps_live_authority_when_the_sqlite_writer_is_busy() {
    let (_directory, state) = mobility_test_state("sliding-write-budget").await;
    let mut session = test_browser_session("203.0.113.10");
    session.expires_at = Some(time_utils::iso_after_seconds(20));
    session.sliding_expiration = Some(SlidingSessionExpiration {
        idle_seconds: 60,
        absolute_expires_at: time_utils::iso_after_seconds(50),
        stream_follows_session: false,
    });
    state
        .storage
        .store
        .add_session("sliding", &session, 20)
        .await
        .unwrap();
    let database = tokio_rusqlite::rusqlite::Connection::open(&state.settings.sqlite_path).unwrap();
    database.execute_batch("BEGIN IMMEDIATE").unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        renew_browser_session(&state, "sliding", &session),
    )
    .await;
    database.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(
        result.unwrap().unwrap(),
        SessionRenewal::Unchanged
    ));
}

#[tokio::test]
async fn batched_ip_owners_preserve_http_stream_normalization_and_revocation() {
    let (_directory, state) = mobility_test_state("batched-ip-owners").await;
    let session = test_browser_session("2001:db8::1");
    state
        .storage
        .store
        .add_session("s", &session, 3600)
        .await
        .unwrap();
    // Legacy member and detail IP can differ: effective_session_ips uses the
    // normalized JSON IP, not the zset member.
    state
        .storage
        .store
        .save_auth_mobility_active_ip_detail(
            "s",
            "legacy-member",
            now_seconds(),
            &json!({"ip":"2001:0db8:0:0:0:0:0:2", "lastSeenAt":now_seconds()}),
            3600,
        )
        .await
        .unwrap();
    assert!(
        list_active_sessions_by_ip(&state, "2001:db8::1")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        list_stream_access_sessions_by_ip(&state, "2001:0db8::1")
            .await
            .unwrap()
            .len(),
        1
    );
    // HTTP retains the legacy normalized-text comparison; stream grants use
    // address equality and therefore accept alternate IPv6 spellings.
    assert!(
        list_active_sessions_by_ip(&state, "2001:db8::2")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        list_active_sessions_by_ip(&state, "2001:0db8:0:0:0:0:0:2")
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        list_stream_access_sessions_by_ip(&state, "2001:db8::2")
            .await
            .unwrap()
            .len(),
        1
    );
    let settings = AuthCredentialSettings::from_config(&state.storage.store.config_snapshot());
    // Discovery must never turn into a positive cache after session deletion.
    assert_eq!(
        state
            .storage
            .store
            .map_auth_session_ip_candidates(Some(1200), std::convert::identity)
            .await
            .unwrap()
            .len(),
        1
    );
    state.storage.store.delete_session("s").await.unwrap();
    assert!(
        restore::confirm_session_ip_candidate(
            &state,
            "s",
            "2001:0db8:0:0:0:0:0:2",
            &settings,
            false,
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        list_active_sessions_by_ip(&state, "2001:db8::2")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn batched_ip_owners_disabled_mobility_uses_canonical_ip_and_expiry() {
    let (_directory, state) = mobility_test_state("batched-ip-single").await;
    let mut next_config = state.storage.store.get_config().await.unwrap();
    next_config["auth_credential_settings"]["session_ip_mobility_enabled"] = json!(false);
    state.storage.store.save_config(&next_config).await.unwrap();
    let live = test_browser_session("203.0.113.10");
    state
        .storage
        .store
        .add_session("live", &live, 3600)
        .await
        .unwrap();
    let mut expired = live.clone();
    expired.expires_at = Some(time_utils::iso_after_seconds(-1));
    state
        .storage
        .store
        .add_session("expired", &expired, 3600)
        .await
        .unwrap();
    state
        .storage
        .store
        .save_auth_mobility_active_ip_detail(
            "live",
            "203.0.113.20",
            now_seconds(),
            &json!({"ip":"203.0.113.20"}),
            3600,
        )
        .await
        .unwrap();
    assert_eq!(
        list_active_sessions_by_ip(&state, "203.0.113.10")
            .await
            .unwrap()
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        vec!["live"]
    );
    assert!(
        list_active_sessions_by_ip(&state, "203.0.113.20")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn batched_ip_candidates_drop_nonmatching_snapshots_before_authority_reads() {
    let (_directory, state) = mobility_test_state("batched-ip-projection").await;
    let target_ip = "203.0.113.42";
    let mut fixture =
        tokio_rusqlite::rusqlite::Connection::open(&state.settings.sqlite_path).unwrap();
    let tx = fixture.transaction().unwrap();
    for index in 0..1000 {
        let mut session = test_browser_session("203.0.113.99");
        session.user_agent = "unmatched-large-session".repeat(100);
        crate::storage::redis_compat::execute_command_in_transaction(
            &tx,
            "SET",
            vec![
                format!("fn_knock:session:nonmatch-{index:04}"),
                serde_json::to_string(&session).unwrap(),
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    assert!(
        restore::resolve_bootstrap_owner(&state, target_ip)
            .await
            .unwrap()
            .is_none()
    );

    let mut matching = test_browser_session(target_ip);
    matching.login_time = "2026-01-01T00:00:00Z".into();
    state
        .storage
        .store
        .add_session("a-match", &matching, 3600)
        .await
        .unwrap();
    for member in [target_ip, "legacy-duplicate-member"] {
        state
            .storage
            .store
            .save_auth_mobility_active_ip_detail(
                "a-match",
                member,
                now_seconds(),
                &json!({"ip":target_ip,"lastSeenAt":now_seconds()}),
                3600,
            )
            .await
            .unwrap();
    }
    let settings = AuthCredentialSettings::from_config(&state.storage.store.config_snapshot());
    let caller_thread = std::thread::current().id();
    let candidate_settings = settings.clone();
    // This is the production projection: its only result is matching IDs, not
    // the 1000 unmatched sessions or even the matching session's object tree.
    let candidate_ids: Vec<String> = state
        .storage
        .store
        .map_auth_session_ip_candidates(
            Some(settings.session_ip_mobility_window_seconds),
            move |candidates| {
                assert_ne!(std::thread::current().id(), caller_thread);
                assert_eq!(candidates.len(), 1001);
                restore::matching_session_ip_candidate_ids(
                    candidates,
                    target_ip,
                    &candidate_settings,
                    false,
                )
            },
        )
        .await
        .unwrap();
    assert_eq!(candidate_ids, vec!["a-match"]);
    assert!(
        candidate_ids.capacity() < 100,
        "projection retained the full candidate allocation"
    );
    assert_eq!(
        list_active_sessions_by_ip(&state, target_ip)
            .await
            .unwrap()
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        vec!["a-match"],
    );
    // Canonical IP plus two matching active details still yields one owner.
    assert_eq!(
        list_stream_access_sessions_by_ip(&state, target_ip)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        restore::resolve_bootstrap_owner(&state, target_ip)
            .await
            .unwrap()
            .unwrap()
            .0,
        "a-match"
    );

    state
        .storage
        .store
        .add_session("z-match", &matching, 3600)
        .await
        .unwrap();
    state
        .storage
        .store
        .save_auth_mobility_active_ip_detail(
            "z-match",
            target_ip,
            now_seconds(),
            &json!({"ip":target_ip,"lastSeenAt":now_seconds()}),
            3600,
        )
        .await
        .unwrap();
    // Equal login times retain the legacy stable key order after filtering.
    assert_eq!(
        list_active_sessions_by_ip(&state, target_ip)
            .await
            .unwrap()
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        vec!["a-match", "z-match"],
    );
    assert!(
        restore::resolve_bootstrap_owner(&state, target_ip)
            .await
            .unwrap()
            .is_none()
    );

    // A projected ID cannot revive authority deleted before confirmation.
    state
        .storage
        .store
        .delete_session(&candidate_ids[0])
        .await
        .unwrap();
    assert!(
        restore::confirm_session_ip_candidate(
            &state,
            &candidate_ids[0],
            target_ip,
            &settings,
            false
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
async fn ip_owner_confirmation_preserves_legacy_json_and_unique_owner_semantics() {
    let target_ip = "203.0.113.42";
    let other_ip = "203.0.113.99";
    for (case, original_ip, final_ip, wrapped) in [
        ("duplicate-same", target_ip, target_ip, false),
        ("duplicate-last-matches", other_ip, target_ip, false),
        ("duplicate-last-differs", target_ip, other_ip, false),
        ("raw-value-wrapper", target_ip, target_ip, true),
    ] {
        let (_directory, state) = mobility_test_state(case).await;
        let mut config = state.storage.store.get_config().await.unwrap();
        config["auth_credential_settings"]["session_ip_mobility_enabled"] = json!(false);
        state.storage.store.save_config(&config).await.unwrap();
        let settings = AuthCredentialSettings::from_config(&config);
        let normal = test_browser_session(target_ip);
        state
            .storage
            .store
            .add_session("a-normal", &normal, 3600)
            .await
            .unwrap();
        let mut compatible = normal.clone();
        compatible.ip = original_ip.to_string();
        let mut raw = serde_json::to_string(&compatible).unwrap();
        if wrapped {
            raw = json!({"$serde_json::private::RawValue": raw}).to_string();
        } else {
            assert_eq!(raw.pop(), Some('}'));
            raw.push_str(&format!(",\"ip\":{}}}", json!(final_ip)));
        }
        // Legacy IP owner lists parse through Value. Direct session decoding
        // deliberately has different duplicate-field/RawValue semantics.
        assert!(
            serde_json::from_str::<LoginSession>(&raw).is_err(),
            "{case}"
        );
        let legacy =
            serde_json::from_value::<LoginSession>(serde_json::from_str::<Value>(&raw).unwrap())
                .unwrap();
        assert_eq!(legacy.ip, final_ip, "{case}");
        state
            .storage
            .store
            .set_string_value_with_optional_ttl("fn_knock:session:b-compatible", &raw, Some(3600))
            .await
            .unwrap();

        let expected_ids = if final_ip == target_ip {
            vec!["a-normal", "b-compatible"]
        } else {
            vec!["a-normal"]
        };
        for owners in [
            list_active_sessions_by_ip(&state, target_ip).await.unwrap(),
            list_stream_access_sessions_by_ip(&state, target_ip)
                .await
                .unwrap(),
        ] {
            assert_eq!(
                owners.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                expected_ids,
                "{case}"
            );
        }
        let owner = restore::resolve_bootstrap_owner(&state, target_ip)
            .await
            .unwrap();
        assert_eq!(
            owner.as_ref().map(|(id, _)| id.as_str()),
            (final_ip != target_ip).then_some("a-normal"),
            "{case}: a second compatible owner must keep bootstrap ambiguous"
        );
        let confirmed = restore::confirm_session_ip_candidate(
            &state,
            "b-compatible",
            final_ip,
            &settings,
            false,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            serde_json::to_value(confirmed).unwrap(),
            serde_json::to_value(legacy).unwrap(),
            "{case}: final authority must use the same list decoding"
        );

        state
            .storage
            .store
            .delete_session("b-compatible")
            .await
            .unwrap();
        assert!(
            restore::confirm_session_ip_candidate(
                &state,
                "b-compatible",
                final_ip,
                &settings,
                false,
            )
            .await
            .unwrap()
            .is_none(),
            "{case}: compatible parsing must not bypass revocation"
        );
        assert_eq!(
            restore::resolve_bootstrap_owner(&state, target_ip)
                .await
                .unwrap()
                .unwrap()
                .0,
            "a-normal"
        );
    }
}

async fn mobility_test_state(name: &str) -> (tempfile::TempDir, AppState) {
    let directory = tempfile::tempdir().expect("temporary auth database");
    let mut settings = {
        let _environment = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = directory.path().join("data");
    settings.gateway_config_dir = directory.path().join("gateway");
    settings.sqlite_path = directory.path().join("fn-knock.sqlite3");
    settings.internal_rpc_token = format!("auth-{name}-test");
    let state = AppState::new(settings).await.expect("auth test state");
    state
        .storage
        .store
        .save_config(&json!({
            "auth_credential_settings": {
                "session_ip_mobility_enabled": true,
                "session_ip_mobility_window_seconds": 1200,
                "post_login_ip_grant_mode": "follow_session"
            }
        }))
        .await
        .expect("mobility config");
    (directory, state)
}

async fn sqlite_data_version(connection: &tokio_rusqlite::Connection) -> i64 {
    connection
        .call(|connection| {
            connection.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
        })
        .await
        .expect("sqlite data_version")
}

#[tokio::test]
async fn unbound_session_refresh_with_mobility_disabled_does_not_need_writer() {
    let (directory, state) = mobility_test_state("unbound-session-write-lock").await;
    let mut config = (*state.storage.store.config_snapshot()).clone();
    config["auth_credential_settings"]["session_ip_mobility_enabled"] = json!(false);
    state.storage.store.save_config(&config).await.unwrap();
    let session_id = "unbound-write-lock";
    let session = test_browser_session("203.0.113.56");
    state
        .storage
        .store
        .add_session(session_id, &session, 3600)
        .await
        .unwrap();
    let fixture =
        tokio_rusqlite::rusqlite::Connection::open(directory.path().join("fn-knock.sqlite3"))
            .unwrap();
    fixture.execute_batch("BEGIN IMMEDIATE").unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        refresh_proxy_session_binding(&state, session_id, "203.0.113.57"),
    )
    .await;
    fixture.execute_batch("ROLLBACK").unwrap();
    result
        .expect("disabled mobility must not need the SQLite writer")
        .unwrap();
    assert_eq!(
        state
            .storage
            .store
            .get_session(session_id)
            .await
            .unwrap()
            .unwrap()
            .ip,
        "203.0.113.56"
    );
    // A later configuration save must take effect without restarting the server.
    config["auth_credential_settings"]["session_ip_mobility_enabled"] = json!(true);
    state.storage.store.save_config(&config).await.unwrap();
    refresh_proxy_session_binding(&state, session_id, "203.0.113.57")
        .await
        .unwrap();
    assert_eq!(
        state
            .storage
            .store
            .get_session(session_id)
            .await
            .unwrap()
            .unwrap()
            .ip,
        "203.0.113.57"
    );
}

#[tokio::test]
async fn hot_session_has_one_touch_and_revocation_does_not_queue_behind_the_gate() {
    let (_dir, state) = mobility_test_state("hot").await;
    let s = test_browser_session("203.0.113.18");
    let store = &state.storage.store;
    store.add_session("hot", &s, 3600).await.unwrap();
    let previous = now_seconds() - 300;
    store
        .save_auth_mobility_active_ip_detail(
            "hot",
            &s.ip,
            previous,
            &json!({"ip":s.ip,"lastSeenAt":previous}),
            3600,
        )
        .await
        .unwrap();
    let db = tokio_rusqlite::rusqlite::Connection::open(&state.settings.sqlite_path).unwrap();
    db.execute_batch("CREATE TABLE touches(n INTEGER); CREATE TRIGGER count_touch AFTER UPDATE ON auth_session_ips BEGIN INSERT INTO touches VALUES(1); END;").unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..32 {
        let (state, s) = (state.clone(), s.clone());
        tasks.spawn(async move {
            sync_browser_session_ip_with_session(&state, "hot", &s, &s.ip, "test")
                .await
                .unwrap()
                .is_some()
        });
    }
    while let Some(result) = tasks.join_next().await {
        assert!(result.unwrap())
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM touches", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let deadline = store
        .browser_cache_deadline("hot", &s.ip, Some(1200))
        .await
        .unwrap();
    assert!(deadline > time_utils::now_ms() && deadline <= (now_seconds() + 1200) * 1000);
    let _guard = acquire_auth_mobility_session_mutation_lease(&state, "hot")
        .await
        .unwrap()
        .unwrap();
    time::timeout(
        std::time::Duration::from_secs(1),
        cleanup::destroy_session_state(&state, "hot"),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(store.get_session("hot").await.unwrap().is_none());
    assert_eq!(
        store
            .browser_cache_deadline("hot", &s.ip, Some(1200))
            .await
            .unwrap(),
        -1
    );
}

#[tokio::test]
async fn budget_expiry_rechecks_authority_and_rejects_concurrent_logout() {
    let (_dir, state) = mobility_test_state("budget").await;
    let s = test_browser_session("203.0.113.19");
    let previous = now_seconds() - 300;
    let store = &state.storage.store;
    store.add_session("budget", &s, 3600).await.unwrap();
    store
        .save_auth_mobility_active_ip_detail(
            "budget",
            &s.ip,
            previous,
            &json!({"ip":s.ip,"lastSeenAt":previous}),
            3600,
        )
        .await
        .unwrap();
    let _guard = acquire_auth_mobility_session_mutation_lease(&state, "budget")
        .await
        .unwrap()
        .unwrap();
    let refresh = || sync_browser_session_ip_with_session(&state, "budget", &s, &s.ip, "test");
    assert!(
        time::timeout(std::time::Duration::from_millis(750), refresh())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    let (result, revoked) = tokio::join!(refresh(), async {
        time::sleep(std::time::Duration::from_millis(20)).await;
        store.destroy_auth_mobility_session("budget").await
    });
    revoked.unwrap();
    assert!(result.unwrap().is_none());
}

#[tokio::test]
async fn whitelist_snapshot_pending_promotion_rechecks_live_ownership_and_deadline() {
    let (_directory, state) = mobility_test_state("publish-recheck").await;
    let session_id = "publish-recheck";
    let ip = "203.0.113.91";
    let store = &state.storage.store;
    store
        .add_session(session_id, &test_browser_session(ip), 3600)
        .await
        .unwrap();
    let mut unexpected = vec![];
    for case in ["expired", "unlinked", "reassigned", "revoked"] {
        let id = format!("whitelist:{case}");
        let owner = format!("auth-mobility:login:{session_id}:{case}");
        let key = crate::whitelist::whitelist_auto_owner_record_key(&owner);
        assert!(
            store
                .add_auth_mobility_pending_whitelist(session_id, &id, &key, 3600)
                .await
                .unwrap()
        );
        let deadline = if case == "expired" {
            now_seconds() - 1
        } else {
            now_seconds() + 3600
        };
        let deferred = crate::whitelist::ensure_pending_session_auto_whitelist(
            &state,
            &owner,
            ip,
            Some(deadline),
            None,
            None,
            &id,
        )
        .await
        .unwrap();
        store
            .update_whitelist_ip_location(&id, ip, "updated")
            .await
            .unwrap();
        match case {
            "unlinked" => store
                .remove_auth_mobility_pending_whitelist(session_id, &id)
                .await
                .unwrap(),
            "reassigned" => store
                .set_string_value_with_optional_ttl(&key, "another", Some(3600))
                .await
                .unwrap(),
            "revoked" => {
                store.delete_session(session_id).await.unwrap();
            }
            _ => {}
        }
        if crate::whitelist::publish_deferred_session_auto_whitelist(&state, session_id, deferred)
            .await
            .is_ok()
            || store
                .get_whitelist_record(&id)
                .await
                .unwrap()
                .is_some_and(|record| record.is_active())
        {
            unexpected.push(case);
        }
    }
    assert!(
        unexpected.is_empty(),
        "promoted invalid grants: {unexpected:?}"
    );
}
