//! One recovery worker per server. Domain checks only wake it; they cannot
//! perform privileged actions or increment the number of failed rounds.
use super::*;
use anyhow::{Context, ensure};
use discovery::Device;
use probe::Evidence;
use serde::Serialize;

mod discovery;
mod host;
mod probe;
#[cfg(test)]
mod tests;

// These settings and the incident marker must not be imported on another NAS.
pub(super) const CONFIG: &str = "fn_knock:runtime:ddns:ipv6-recovery";
const PERIOD: i64 = 600;
const RETRY: i64 = 60;
const COOLDOWN: i64 = 3600;

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Update {
    enabled: bool,
    interface_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(super) struct Config {
    enabled: bool,
    device: Option<Device>,
    revision: String,
}

async fn config(state: &AppState) -> anyhow::Result<Config> {
    match state.storage.store.get_string_value(CONFIG).await? {
        Some(raw) => Ok(serde_json::from_str(&raw)?),
        None => Ok(Config::default()),
    }
}

pub(super) async fn validate(state: &AppState, update: Update) -> anyhow::Result<Value> {
    ensure!(host::supported(state), "unsupported runtime");
    let device = if update.enabled {
        Some(
            discovery::devices()
                .await?
                .into_iter()
                .find(|d| d.name == update.interface_name)
                .context("unsupported recovery device")?,
        )
    } else {
        config(state).await?.device
    };
    Ok(serde_json::to_value(Config {
        enabled: update.enabled,
        device,
        revision: Uuid::new_v4().to_string(),
    })?)
}

pub(super) fn supported(state: &AppState) -> bool {
    host::supported(state)
}

fn is_timeout(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    ["timed out", "timeout", "超时"]
        .iter()
        .any(|s| message.contains(s))
}

pub(super) fn network_error(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    is_timeout(&message) || message.contains("unreachable") || message.contains("no route")
}

pub(super) fn notify(state: &AppState) {
    if host::supported(state) {
        state.ddns_recovery_notify.notify_one();
    }
}

fn snapshot(cfg: &Config, previous: &Value) -> Value {
    json!({
        "enabled": cfg.enabled,
        "interfaceName": cfg.device.as_ref().map(|d| d.name.as_str()).unwrap_or(""),
        "phase": if previous["revision"].is_null() { "blocked" } else { "idle" },
        "detected": previous["detected"].as_str().unwrap_or(""),
        "interfaces": previous["interfaces"].as_array().cloned().unwrap_or_default(),
        "excludedInterfaces": previous["excludedInterfaces"],
        "discoveryError": previous["discoveryError"],
    })
}

async fn scan_interfaces(
    state: &AppState,
    scan: impl Future<Output = anyhow::Result<discovery::Scan>>,
) -> anyhow::Result<Vec<Device>> {
    let _guard = state.ddns_recovery_scan.lock().await;
    let result = scan.await;
    discovery::publish(&mut *state.ddns_recovery_status.write().await, result)
}

pub(super) async fn refresh_interfaces(state: &AppState) {
    if supported(state)
        && let Err(err) = scan_interfaces(state, discovery::scan()).await
    {
        // The status response includes the failed stage so the page can
        // still show the persisted switch and allow disabling recovery.
        tracing::warn!(%err, "DDNS IPv6 interface refresh failed");
    }
}

pub(super) async fn status(state: &AppState) -> Value {
    if !supported(state) {
        return Value::Null;
    }
    let mut data = state.ddns_recovery_status.read().await.clone();
    let Ok(cfg) = config(state).await else {
        return Value::Null;
    };
    if data.is_null() || data["revision"] != cfg.revision {
        // Host discovery can fail during startup. The persisted switch must
        // still be visible so the administrator can turn off recovery.
        return snapshot(&cfg, &data);
    }
    if let Some(obj) = data.as_object_mut() {
        obj.remove("live");
        obj.remove("revision");
        if obj
            .get("cooldownUntil")
            .and_then(Value::as_i64)
            .is_some_and(|v| v <= now())
        {
            obj.remove("cooldownUntil");
        }
    }
    data
}

pub(super) fn dynamic(target: &DDNSTargetRecord) -> bool {
    let field = |key: &str| target.config.get(key).map(String::as_str);
    target.meta.provider.is_some()
        && (target.meta.is_primary || target.meta.enabled)
        && update_scope_flags(normalize_update_scope(field(DDNS_UPDATE_SCOPE_FIELD))).1
        && matches!(
            normalize_ip_source(field(DDNS_IP_SOURCE_FIELD)),
            "interface" | "public"
        )
}

fn matches_target(target: &DDNSTargetRecord, d: &Device, auto: bool) -> bool {
    let name = normalize_network_interface(
        target
            .config
            .get(DDNS_NETWORK_INTERFACE_FIELD)
            .map(String::as_str),
    );
    dynamic(target)
        && (name == d.name
            || (name.is_empty()
                && auto
                && normalize_ip_source(
                    target.config.get(DDNS_IP_SOURCE_FIELD).map(String::as_str),
                ) == "public"))
}

async fn active(state: &AppState, d: &Device) -> anyhow::Result<bool> {
    if state
        .storage
        .store
        .get_string_value(DDNS_ENABLED)
        .await?
        .as_deref()
        != Some("true")
    {
        return Ok(false);
    }
    let routes = discovery::defaults().await?;
    let auto = routes.is_empty() || (routes.len() == 1 && routes.contains(&d.name));
    let tr = Translator::from_state(state).await;
    Ok(list_targets(state)
        .await?
        .iter()
        .any(|t| matches_target(t, d, auto) && target_config_incomplete_reason(t, &tr).is_none()))
}

async fn verified(state: &AppState) -> Option<(Device, Value)> {
    if !supported(state) {
        return None;
    }
    let data = state.ddns_recovery_status.read().await.clone();
    if data["enabled"] != true
        || !data["live"].is_array()
        || data["checkedAt"].as_i64()? + PERIOD + RETRY < now()
    {
        return None;
    }
    let cfg = config(state).await.ok()?;
    if !cfg.enabled || data["revision"] != cfg.revision {
        return None;
    }
    Some((cfg.device?, data))
}

pub(super) struct RetryScope {
    device: Device,
    auto: bool,
}

impl RetryScope {
    pub(super) fn includes(&self, target: &DDNSTargetRecord) -> bool {
        matches_target(target, &self.device, self.auto)
    }
}

pub(super) async fn retry_scope(state: &AppState) -> anyhow::Result<RetryScope> {
    let (device, _) = verified(state)
        .await
        .context("recovery addresses expired")?;
    let routes = discovery::defaults().await?;
    let auto = routes.len() == 1 && routes.contains(&device.name);
    Ok(RetryScope { device, auto })
}

pub(super) async fn live_source(
    state: &AppState,
    target: &DDNSTargetRecord,
) -> Option<(String, IpAddr)> {
    let (d, data) = verified(state).await?;
    let routes = discovery::defaults().await.ok()?;
    if !matches_target(target, &d, routes.len() == 1 && routes.contains(&d.name))
        || !discovery::devices().await.ok()?.contains(&d)
    {
        return None;
    }
    let live = data["live"].as_array()?;
    let item = list_ddns_network_interfaces()
        .into_iter()
        .find(|v| v["name"] == d.name)?;
    let addr = interface_ips(&item, 6)
        .into_iter()
        .find(|ip| live.iter().any(|v| v == &ip.to_string()))?;
    Some((d.name, addr))
}

// Use only freshly verified candidates which still satisfy the user's selector.
// A fixed legacy index or an explicit rule that excludes all live addresses wins.
pub(super) async fn prefer_live(
    state: &AppState,
    target: &DDNSTargetRecord,
    ips: &mut ResolvedTargetIps,
) {
    if ips.source != "interface" || !dynamic(target) {
        return;
    }
    let Some((device, data)) = verified(state).await else {
        return;
    };
    if !matches_target(target, &device, false) {
        return;
    }
    let Some(live) = data["live"].as_array() else {
        return;
    };
    let Some(selection) = ips
        .interface_resolutions
        .get("ipv6")
        .and_then(|r| r.selection.as_ref())
    else {
        return;
    };
    if let Some(current) = &ips.ipv6
        && !live.iter().any(|a| a == current)
        && let Some(addr) = selection
            .eligible
            .iter()
            .filter_map(|a| a["address"].as_str())
            .find(|ip| live.iter().any(|v| v == *ip))
    {
        let tr = Translator::from_state(state).await;
        ips.selection_logs
            .push(ddns_text(&tr, "recovery.alternative", &[]));
        ips.ipv6 = Some(addr.to_owned());
    }
}

#[derive(Default, Debug)]
struct Rounds {
    revision: String,
    retry_pending: bool,
    failed: u8,
    healthy: u8,
    next: i64,
    last: i64,
}
#[derive(PartialEq, Eq, Debug)]
enum Action {
    Wait,
    Refresh,
    Verify,
    Observe,
    Uncertain,
}

impl Rounds {
    async fn retry_ddns(&mut self, state: &AppState) -> anyhow::Result<()> {
        self.retry_pending = true;
        if try_automatic_ddns_check(state, "recovery", false, false).await? {
            self.retry_pending = false;
        } else {
            self.next = now() + RETRY;
        }
        Ok(())
    }

    fn record(&mut self, evidence: &Evidence, at: i64, used: bool, until: i64) -> Action {
        self.last = at;
        self.next = at + RETRY;
        match evidence {
            Evidence::Reachable(_) => {
                self.failed = 0;
                self.healthy = self.healthy.saturating_add(1);
                if used && self.healthy < 2 {
                    return Action::Wait;
                }
                self.next = at + PERIOD;
                Action::Verify
            }
            Evidence::Inconclusive => {
                self.healthy = 0;
                self.failed = 0;
                self.next = at + PERIOD;
                Action::Uncertain
            }
            Evidence::Offline | Evidence::Missing => {
                self.healthy = 0;
                self.failed = self.failed.saturating_add(1);
                if used || at < until {
                    self.next = at + PERIOD;
                    Action::Observe
                } else if self.failed >= 3 {
                    Action::Refresh
                } else {
                    Action::Wait
                }
            }
        }
    }
}

fn keys(d: &Device) -> (String, String) {
    (
        format!("{CONFIG}:incident:{}", d.mac),
        format!("{CONFIG}:history:{}", d.mac),
    )
}

async fn log(state: &AppState, d: &Device, phase: &str, alert: bool) -> anyhow::Result<()> {
    let tr = Translator::from_state(state).await;
    let message = format!(
        "[IPv6 · {}] {}",
        d.name,
        ddns_text(&tr, &format!("recovery.{phase}"), &[])
    );
    let level = if matches!(phase, "healthy" | "restored" | "alternative") {
        "info"
    } else {
        "warn"
    };
    let entry = json!({"time":time_utils::now_iso(),"level":level,"message":message});
    state
        .storage
        .store
        .append_log_buffer(
            DDNS_LOGS,
            &[entry.to_string()],
            DDNS_LOG_TTL_SECONDS,
            DDNS_LOG_MAX_LEN,
        )
        .await?;
    if alert {
        system_events::publish_ddns_update_completed_event(state,json!({
            "target_id":format!("ipv6-recovery-{}",d.name),"target_name":format!("IPv6 · {}",d.name),
            "provider":"NetworkManager","success":level=="info","trigger":"recovery",
            "update_scope":"ipv6_only","ip_source":"interface","message":message,
            "network_recovery":true
        })).await?;
    }
    Ok(())
}

async fn phase(state: &AppState, d: &Device, value: &str, alert: bool) {
    let mut data = state.ddns_recovery_status.write().await;
    if data["phase"] == value {
        return;
    }
    data["phase"] = json!(value);
    drop(data);
    if let Err(err) = log(state, d, value, alert).await {
        tracing::warn!(%err,"DDNS recovery event failed");
    }
}

async fn current(state: &AppState, cfg: &Config, d: &Device) -> anyhow::Result<bool> {
    Ok(!state.shutdown.is_cancelled()
        && config(state).await? == *cfg
        && active(state, d).await?
        && discovery::devices().await?.contains(d))
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Restored(Vec<Ipv6Addr>),
    Failed,
    RolledBack,
    Unknown,
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Self::Restored(_) => "restored",
            Self::Failed => "failed",
            Self::RolledBack => "rolledBack",
            Self::Unknown => "unknown",
        }
    }

    fn record(&self, data: &mut Value, at: i64) {
        data["lastResult"] = json!(self.label());
        if let Self::Restored(addresses) = self {
            data["live"] = json!(addresses);
            data["checkedAt"] = json!(at);
        } else {
            data["live"] = Value::Null;
        }
    }
}

async fn reconnect(state: &AppState, cfg: &Config, d: &Device) -> anyhow::Result<Outcome> {
    ensure!(current(state, cfg, d).await?, "recovery settings changed");
    let (key, history) = keys(d);
    let store = &state.storage.store;
    let guard = host::Checkpoint::create(d).await?;
    let at = now();
    let marker = json!({"lockId":Uuid::new_v4().to_string(),"at":at});
    // Bound preflight so activation and rollback fit the 120 s checkpoint.
    // If nothing was activated, discard the checkpoint on every exit path.
    let reserve = async {
        if !current(state, cfg, d).await? || !store.claim_json_once(&key, &marker).await? {
            return Ok::<_, anyhow::Error>(false);
        }
        store
            .set_json_value(&history, &json!({"at":at,"result":"unknown"}))
            .await?;
        phase(state, d, "reconnecting", false).await;
        current(state, cfg, d).await
    };
    let reservation = tokio_time::timeout(Duration::from_secs(25), reserve).await;
    if !matches!(reservation, Ok(Ok(true))) {
        guard.commit().await?;
        reservation??;
        return Ok(Outcome::Unknown);
    }
    let outcome = protected_activation(&guard, d, state).await?;
    store
        .set_json_value(&history, &json!({"at":at,"result":outcome.label()}))
        .await?;
    Ok(outcome)
}

#[async_trait::async_trait]
trait Activation: Sync {
    async fn activate(&self, d: &Device) -> anyhow::Result<()>;
    async fn rollback(&self) -> anyhow::Result<()>;
    async fn commit(&self) -> anyhow::Result<()>;
}

async fn protected_activation(
    guard: &impl Activation,
    d: &Device,
    state: &AppState,
) -> anyhow::Result<Outcome> {
    let activation = tokio_time::timeout(Duration::from_secs(65), guard.activate(d)).await;
    let outcome = if matches!(activation, Ok(Ok(()))) {
        guard.commit().await?;
        match probe::check(state, d).await? {
            Evidence::Reachable(addresses) => Outcome::Restored(addresses),
            Evidence::Inconclusive => Outcome::Unknown,
            _ => Outcome::Failed,
        }
    } else {
        tracing::warn!(?activation, "DDNS activation failed, requesting rollback");
        guard.rollback().await?;
        Outcome::RolledBack
    };
    Ok(outcome)
}

async fn refresh(state: &AppState, cfg: &Config, d: &Device) -> anyhow::Result<Outcome> {
    phase(state, d, "refreshing", false).await;
    // A stale prefix may still have a default route. After three failed
    // rounds, solicit a fresh advertisement even if the route is present.
    if current(state, cfg, d).await?
        && let Err(err) = host::solicit(d)
    {
        tracing::warn!(%err, "router discovery unavailable, rechecking address and routes");
    }
    tokio_time::sleep(Duration::from_secs(12)).await;
    ensure!(current(state, cfg, d).await?, "recovery settings changed");
    match probe::check(state, d).await? {
        Evidence::Reachable(addresses) => Ok(Outcome::Restored(addresses)),
        Evidence::Inconclusive => Ok(Outcome::Unknown),
        _ => reconnect(state, cfg, d).await,
    }
}

async fn tick(
    state: &AppState,
    rounds: &mut Rounds,
    woken: bool,
    scan: impl Future<Output = anyhow::Result<discovery::Scan>>,
) -> anyhow::Result<()> {
    let cfg = config(state).await?;
    let at = now();
    let changed = cfg.revision != rounds.revision;
    if changed {
        *rounds = Rounds {
            revision: cfg.revision.clone(),
            ..Default::default()
        };
    }
    if !changed && at < rounds.next && (!woken || !cfg.enabled || at < rounds.last + RETRY) {
        // A manual refresh can empty a previously populated list while the
        // worker is waiting for its next probe. Only retry discovery on the
        // minute timer here. Preserve the probe deadline and failure count.
        let retry = !woken
            && state.ddns_recovery_status.read().await["interfaces"]
                .as_array()
                .is_some_and(Vec::is_empty);
        if retry && let Err(err) = scan_interfaces(state, scan).await {
            tracing::warn!(%err, "DDNS IPv6 interface retry failed");
        }
        return Ok(());
    }
    let devices = scan_interfaces(state, scan).await?;
    let device = cfg.device.as_ref();
    let mut data = state.ddns_recovery_status.write().await;
    if data["revision"] != cfg.revision {
        *data = snapshot(&cfg, &data);
        data["phase"] = json!("idle");
        data["revision"] = json!(cfg.revision);
    }
    drop(data);
    let Some(d) = device.filter(|_| cfg.enabled) else {
        state.ddns_recovery_status.write().await["phase"] = json!("idle");
        rounds.next = at + if devices.is_empty() { RETRY } else { PERIOD };
        return Ok(());
    };
    if !devices.contains(d) || !active(state, d).await? {
        let mut data = state.ddns_recovery_status.write().await;
        data["phase"] = json!(if devices.contains(d) {
            "paused"
        } else {
            "blocked"
        });
        data["live"] = Value::Null;
        *rounds = Rounds {
            revision: cfg.revision,
            ..Default::default()
        };
        return Ok(());
    }
    let (key, history) = keys(d);
    let store = &state.storage.store;
    let marker = store.get_json_value(&key).await?.unwrap_or(Value::Null);
    let used = !marker.is_null();
    let history = store.get_json_value(&history).await?.unwrap_or(Value::Null);
    let until = history["at"]
        .as_i64()
        .unwrap_or(0)
        .max(marker["at"].as_i64().unwrap_or(0))
        .saturating_add(COOLDOWN);
    let evidence = probe::check(state, d).await?;
    if !current(state, &cfg, d).await? {
        rounds.failed = 0;
        rounds.healthy = 0;
        rounds.next = now() + RETRY;
        return Ok(());
    }
    let action = rounds.record(&evidence, at, used, until);
    let mut data = state.ddns_recovery_status.write().await;
    data["checkedAt"] = json!(at);
    data["cooldownUntil"] = json!((until > at).then_some(until));
    data["lastResult"] = history["result"].clone();
    let live = if let Evidence::Reachable(addresses) = &evidence {
        json!(addresses)
    } else {
        Value::Null
    };
    let new_live = data["live"] != live;
    data["live"] = live;
    drop(data);
    match action {
        Action::Observe => phase(state, d, "failed", false).await,
        Action::Wait => phase(state, d, "checking", false).await,
        Action::Uncertain => phase(state, d, "unknown", false).await,
        Action::Verify => {
            if let Some(lock) = marker["lockId"].as_str() {
                store.delete_lock_if_owned(&key, lock).await?;
            }
            let already_restored = history["result"] == "restored";
            phase(state, d, "healthy", used && !already_restored).await;
            if rounds.retry_pending || new_live || (used && !already_restored) {
                rounds.retry_ddns(state).await?;
            }
        }
        Action::Refresh => {
            let result = match refresh(state, &cfg, d).await {
                Ok(result) => result,
                Err(err) => {
                    if config(state).await? == cfg {
                        phase(state, d, "blocked", true).await;
                    }
                    // A D-Bus reply may have been lost after an action. Do not reissue it.
                    return Err(err);
                }
            };
            rounds.next = now() + RETRY;
            rounds.last = now();
            rounds.failed = 0;
            if config(state).await? != cfg {
                return Ok(());
            }
            let attempted = store
                .get_json_value(&key)
                .await?
                .and_then(|v| v["at"].as_i64());
            let mut data = state.ddns_recovery_status.write().await;
            result.record(&mut data, now());
            if let Some(at) = attempted {
                data["cooldownUntil"] = json!(at + COOLDOWN);
            }
            drop(data);
            let restored = matches!(result, Outcome::Restored(_));
            phase(
                state,
                d,
                if restored { "healthy" } else { result.label() },
                true,
            )
            .await;
            if restored {
                rounds.retry_ddns(state).await?;
            }
        }
    }
    Ok(())
}

pub(super) fn start(state: &AppState) {
    if !host::supported(state) {
        return;
    }
    let worker = state.clone();
    state.spawn_background("ddns-ipv6-recovery", async move {
        let mut rounds = Rounds::default();
        let mut woken = true;
        loop {
            let result = tokio::select! {
                _ = worker.shutdown.cancelled() => break,
                result = tick(&worker, &mut rounds, woken, discovery::scan()) => result,
            };
            if let Err(err) = result {
                tracing::warn!(%err, "DDNS IPv6 recovery paused");
                let mut data = worker.ddns_recovery_status.write().await;
                if !data.is_null() {
                    data["phase"] = json!("blocked");
                    data["live"] = Value::Null;
                }
                rounds.failed = 0;
                rounds.healthy = 0;
                rounds.next = now() + RETRY;
            }
            let delay = if rounds.next == 0 {
                RETRY
            } else {
                (rounds.next - now()).clamp(1, RETRY)
            };
            woken = tokio::select! {
                _ = worker.shutdown.cancelled() => break,
                _ = worker.ddns_recovery_notify.notified() => true,
                _ = tokio_time::sleep(Duration::from_secs(delay as u64)) => false,
            };
        }
    });
}

#[derive(Clone, Debug)]
pub(super) struct AddressWarning {
    pub message: String,
    pub signal: Option<&'static str>,
}

impl AddressWarning {
    // Classify the original error before localization. Both families may
    // fail in the same round, each for a completely different reason.
    pub fn lookup(tr: &Translator, family: &str, other_ok: bool, error: String) -> Self {
        let key = match (family, other_ok) {
            ("ipv4", true) => "ipv4FailedContinueIpv6",
            ("ipv4", false) => "ipv4Failed",
            (_, true) => "ipv6FailedContinueIpv4",
            (_, false) => "ipv6Failed",
        };
        let signal = match family {
            "ipv6" if network_error(&error) => Some("ipv6"),
            "ipv4" if other_ok && is_timeout(&error) => Some("dual"),
            _ => None,
        };
        Self {
            message: ddns_text(tr, key, &[("error", error)]),
            signal,
        }
    }
}

pub(super) fn lookup_result(state: &AppState, ips: &ResolvedTargetIps) -> Option<&'static str> {
    supported(state).then_some(if ips.warnings.is_empty() {
        "resolved"
    } else {
        "partial"
    })
}
