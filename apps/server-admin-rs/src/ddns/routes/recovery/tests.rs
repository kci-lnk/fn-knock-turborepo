use super::*;

#[test]
fn three_failures_then_only_once_even_past_cooldown() {
    let mut rounds = Rounds::default();
    let at = 10_000;
    for i in 0..2 {
        assert_eq!(
            rounds.record(&Evidence::Offline, at + i * 60, false, 0),
            Action::Wait
        );
    }
    assert_eq!(
        rounds.record(&Evidence::Missing, at + 120, false, 0),
        Action::Refresh
    );
    for i in [180, 900, 7200] {
        assert_eq!(
            rounds.record(&Evidence::Offline, at + i, true, at + COOLDOWN),
            Action::Observe
        );
    }
    let up = Evidence::Reachable(vec![Ipv6Addr::LOCALHOST]);
    assert_eq!(rounds.record(&up, at + 7300, true, 0), Action::Wait);
    assert_eq!(rounds.record(&up, at + 7360, true, 0), Action::Verify);
    assert_eq!(
        rounds.record(&Evidence::Offline, at + 7420, false, 0),
        Action::Wait
    );
}

#[test]
fn incomplete_probes_and_cooldown_cannot_activate() {
    let mut r = Rounds::default();
    r.record(&Evidence::Missing, 100, false, 0);
    r.record(&Evidence::Missing, 160, false, 0);
    assert_eq!(
        r.record(&Evidence::Inconclusive, 220, false, 0),
        Action::Uncertain
    );
    assert_eq!(r.record(&Evidence::Offline, 280, false, 0), Action::Wait);
    assert_eq!(
        r.record(&Evidence::Offline, 340, false, 500),
        Action::Observe
    );
    assert_eq!(
        r.record(&Evidence::Offline, 400, false, 500),
        Action::Observe
    );
}

#[test]
fn ignore_invalid_and_deprecated_addresses() {
    let item = json!({"addresses":[
 {"family":"ipv6","address":"240e::1","deprecated":true},
 {"family":"ipv6","address":"240e::2","tentative":true},
 {"family":"ipv6","address":"240e::3","dadFailed":true},
 {"family":"ipv6","address":"240e::4","temporary":true},
 {"family":"ipv6","address":"240e::5"},
 {"family":"ipv4","address":"192.168.1.2"}]});
    assert_eq!(
        interface_ips(&item, 6)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["240e::5", "240e::4"]
    );
    assert_eq!(interface_ips(&item, 4).len(), 1);
}

#[tokio::test]
async fn incident_is_atomic_and_only_owner_can_clear() {
    let (_dir, state) = super::super::tests::ddns_test_state().await;
    let store = &state.storage.store;
    let key = "fn_knock:runtime:ddns:ipv6-recovery:incident:test";
    let v = json!({"lockId":"first"});
    let (a, b) = tokio::join!(
        store.claim_json_once(key, &v),
        store.claim_json_once(key, &v)
    );
    assert_ne!(a.unwrap(), b.unwrap());
    assert!(!store.delete_lock_if_owned(key, "stale").await.unwrap());
    assert!(!store.claim_json_once(key, &v).await.unwrap());
    assert!(store.delete_lock_if_owned(key, "first").await.unwrap());
    assert!(store.claim_json_once(key, &v).await.unwrap());
}

#[tokio::test]
async fn rejects_non_fpk_settings_without_invoking_host() {
    let (_dir, state) = super::super::tests::ddns_test_state().await;
    assert!(status(&state).await.is_null());
    assert!(
        validate(
            &state,
            Update {
                enabled: true,
                interface_name: "ens33".into()
            }
        )
        .await
        .is_err()
    );
    assert!(!discovery::valid_name("-all"));
    assert!(!discovery::valid_name("../etc"));
    assert!(discovery::valid_name("ens33"));
}

#[test]
fn only_relevant_dynamic_targets_match() {
    let d = Device {
        name: "ens33".into(),
        mac: "mock".into(),
        uuid: "mock".into(),
    };
    let mut t = default_primary_target();
    t.meta.provider = Some("dnspod".into());
    assert!(matches_target(&t, &d, true));
    assert!(!matches_target(&t, &d, false));
    t.config.insert("network_interface".into(), "ens34".into());
    assert!(!matches_target(&t, &d, true));
    t.config.insert("network_interface".into(), "ens33".into());
    t.config.insert("ip_source".into(), "static".into());
    assert!(!matches_target(&t, &d, true));
    t.config.insert("ip_source".into(), "interface".into());
    assert!(matches_target(&t, &d, false));
    t.config.insert("update_scope".into(), "ipv4_only".into());
    assert!(!matches_target(&t, &d, true));
}

#[tokio::test]
async fn interrupted_activation_rolls_back_without_retrying() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Broken {
        attempted: AtomicUsize,
        rolled_back: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl Activation for Broken {
        async fn activate(&self, d: &Device) -> anyhow::Result<()> {
            assert_eq!(d.name, "ens33");
            self.attempted.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("simulated lost management connection")
        }
        async fn rollback(&self) -> anyhow::Result<()> {
            self.rolled_back.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn commit(&self) -> anyhow::Result<()> {
            anyhow::bail!("unexpected commit")
        }
    }
    let (_dir, state) = super::super::tests::ddns_test_state().await;
    let device = Device {
        name: "ens33".into(),
        uuid: "test".into(),
        mac: "mock".into(),
    };
    let guard = Broken::default();
    assert_eq!(
        protected_activation(&guard, &device, &state).await.unwrap(),
        Outcome::RolledBack
    );
    assert_eq!(guard.attempted.load(Ordering::SeqCst), 1);
    assert_eq!(guard.rolled_back.load(Ordering::SeqCst), 1);
}

#[test]
fn address_signals_separate_ipv4_and_ipv6_failures() {
    for locale in ["zh-CN", "en"] {
        let tr = Translator::new(locale);
        let signal = |family, other_ok, error: &str| {
            AddressWarning::lookup(&tr, family, other_ok, error.into()).signal
        };
        assert_eq!(signal("ipv4", false, "operation timed out"), None);
        assert_eq!(signal("ipv6", false, "invalid response"), None);
        assert_eq!(signal("ipv4", true, "operation timed out"), Some("dual"));
        assert_eq!(signal("ipv4", true, "no route"), None);
        assert_eq!(signal("ipv6", true, "no route to host"), Some("ipv6"));
        assert_eq!(signal("ipv6", false, "operation timed out"), Some("ipv6"));
    }
}

#[test]
fn immediate_retry_sees_new_addresses_and_discards_stale_ones() {
    let mut data = json!({"live":["240e::1"], "checkedAt":100});
    let outcome = Outcome::Restored(vec!["240e::2".parse().unwrap()]);
    outcome.record(&mut data, 200);
    assert_eq!(data["live"], json!(["240e::2"]));
    assert_eq!(data["checkedAt"], 200);
    assert_eq!(data["lastResult"], "restored");
    Outcome::RolledBack.record(&mut data, 201);
    assert!(data["live"].is_null());
    assert_eq!(data["lastResult"], "rolledBack");
}

#[test]
fn persisted_switch_survives_discovery_failure_without_leaking_identity() {
    let cfg = Config {
        enabled: true,
        device: Some(Device {
            name: "ens33".into(),
            mac: "private".into(),
            uuid: "private".into(),
        }),
        revision: "private".into(),
    };
    let data = snapshot(&cfg, &Value::Null);
    assert_eq!(data["phase"], "blocked");
    assert_eq!(data["enabled"], true);
    assert_eq!(data["interfaceName"], "ens33");
    assert_eq!(data["interfaces"], json!([]));
    assert!(!data.to_string().contains("private"));
}

#[test]
fn recovery_retry_does_not_run_unrelated_targets() {
    let scope = RetryScope {
        device: Device {
            name: "ens33".into(),
            uuid: "a".into(),
            mac: "b".into(),
        },
        auto: true,
    };
    let mut target = default_primary_target();
    target.meta.provider = Some("dnspod".into());
    assert!(scope.includes(&target));
    target
        .config
        .insert("network_interface".into(), "ens34".into());
    assert!(!scope.includes(&target));
    target
        .config
        .insert("network_interface".into(), "ens33".into());
    target.config.insert("ip_source".into(), "domain".into());
    assert!(!scope.includes(&target));
}

#[tokio::test]
async fn recovery_retry_waits_for_busy_ddns_without_reactivating() {
    let (_dir, state) = super::super::tests::ddns_test_state().await;
    let store = &state.storage.store;
    store.set_string_value(DDNS_ENABLED, "true").await.unwrap();
    let lock = format!("fn_knock:lock:{DDNS_UPDATE_LOCK_NAME}");
    store
        .set_json_value(&lock, &json!({"lockId":"cron"}))
        .await
        .unwrap();
    let mut rounds = Rounds::default();
    let before = now();
    rounds.retry_ddns(&state).await.unwrap();
    assert!(rounds.retry_pending);
    assert!(rounds.next >= before + RETRY);
    assert_eq!(rounds.failed, 0);
    assert_eq!(
        store.get_json_value(&lock).await.unwrap().unwrap()["lockId"],
        "cron"
    );
    store.set_string_value(DDNS_ENABLED, "false").await.unwrap();
    rounds.retry_ddns(&state).await.unwrap();
    assert!(!rounds.retry_pending);
}

#[tokio::test]
async fn disabled_recovery_retries_empty_discovery_after_one_minute() {
    let (_dir, state) = super::super::tests::ddns_test_state().await;
    let mut rounds = Rounds::default();
    let before = now();
    tick(&state, &mut rounds, false, async {
        Ok(discovery::Scan::default())
    })
    .await
    .unwrap();
    assert!((before + 60..=now() + 60).contains(&rounds.next));
    let next = rounds.next;
    tick(&state, &mut rounds, true, async {
        anyhow::bail!("unexpected early scan")
    })
    .await
    .unwrap();
    assert_eq!(rounds.next, next);
    assert_eq!(rounds.failed, 0);
    let data = state.ddns_recovery_status.read().await;
    assert_eq!(data["enabled"], false);
    assert_eq!(data["interfaces"], json!([]));
    assert_eq!(data["phase"], "idle");
    assert!(data["checkedAt"].is_null());
}

#[test]
fn status_scan_is_opt_in() {
    let parse = |v| {
        serde_json::from_value::<StatusQuery>(v)
            .unwrap()
            .refresh_recovery_interfaces
    };
    assert!(!parse(json!({})));
    assert!(parse(json!({"refreshRecoveryInterfaces":true})));
}

#[tokio::test]
async fn empty_manual_scan_during_long_wait_retries_discovery_only() {
    let (_dir, state) = super::super::tests::ddns_test_state().await;
    let next = now() + PERIOD;
    let mut rounds = Rounds {
        next,
        failed: 2,
        ..Default::default()
    };
    *state.ddns_recovery_status.write().await = json!({
        "phase":"healthy", "interfaces":[], "discoveryError":"routes"
    });
    tick(&state, &mut rounds, false, async {
        Ok(discovery::Scan::default())
    })
    .await
    .unwrap();
    let data = state.ddns_recovery_status.read().await;
    assert!(data["discoveryError"].is_null());
    assert_eq!(data["phase"], "healthy");
    assert_eq!(rounds.next, next);
    assert_eq!(rounds.failed, 2);
}
