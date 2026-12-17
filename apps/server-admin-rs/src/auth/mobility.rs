use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, sync::Arc};
use tokio::time;

use crate::{
    auth::session_expiration::{
        SessionExpirationSettings, SessionRenewal, SlidingSessionExpiration,
    },
    auth_mobility_keys::subject_hash as auth_mobility_subject_hash,
    http_utils::normalize_session_client_ip,
    i18n::{DEFAULT_LOCALE, Translator},
    ip_location,
    state::AppState,
    store::{LoginSession, TotpCredential},
    system_events, time_utils, whitelist,
};

const MAX_SESSION_ACTIVE_IPS: usize = 32;
const DEFAULT_SESSION_TTL_SECONDS: i64 = 24 * 3600;
const DEFAULT_REMEMBER_ME_TTL_SECONDS: i64 = 365 * 24 * 3600;
const DEFAULT_POST_LOGIN_IP_GRANT_TTL_SECONDS: i64 = 3600;
const DEFAULT_SESSION_IP_MOBILITY_WINDOW_SECONDS: i64 = 20 * 60;
const MAX_AUTH_TTL_SECONDS: i64 = 5 * 365 * 24 * 3600;
const AUTH_MOBILITY_MAINTENANCE_INTERVAL_SECONDS: u64 = 60;
// Activity timestamps are housekeeping data, not authorization state. Coalescing
// identical touches keeps segmented media requests from rewriting the same
// session/binding/active-IP records for every segment while still refreshing at
// least twice inside the minimum (60 second) mobility window.
const AUTH_ACTIVITY_TOUCH_MIN_INTERVAL_SECONDS: i64 = 30;

// SQLite transactions remain the authority. The local guard only coordinates
// multi-step work. A canceled waiter never leaves a database lease behind.
pub(crate) struct AuthMobilitySessionMutationLease {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    shutdown: tokio_util::sync::CancellationToken,
}
impl AuthMobilitySessionMutationLease {
    async fn ensure_valid(&self) -> anyhow::Result<bool> {
        Ok(!self.shutdown.is_cancelled())
    }
    async fn release(self) -> anyhow::Result<bool> {
        drop(self);
        Ok(true)
    }
}

pub(crate) async fn acquire_auth_mobility_session_mutation_lease(
    state: &AppState,
    session_id: &str,
) -> anyhow::Result<Option<AuthMobilitySessionMutationLease>> {
    acquire_auth_mobility_session_mutation_lease_until(
        state,
        session_id,
        time::Instant::now() + state.settings.request_timeout,
    )
    .await
}

async fn acquire_auth_mobility_session_mutation_lease_until(
    state: &AppState,
    session_id: &str,
    deadline: time::Instant,
) -> anyhow::Result<Option<AuthMobilitySessionMutationLease>> {
    let _phase = crate::auth::diagnostics::enter("mobility_lock");
    let gate = {
        let mut gates = state
            .security
            .session_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if gates.len() >= 128 {
            gates.retain(|_, gate| gate.strong_count() != 0);
        }
        let slot = gates.entry(session_id.to_owned()).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let gate = Arc::new(tokio::sync::Mutex::new(()));
            *slot = Arc::downgrade(&gate);
            gate
        })
    };
    tokio::select! {
        biased;
        _ = state.shutdown.cancelled() => Ok(None),
        _ = time::sleep_until(deadline) => Ok(None),
        guard = gate.lock_owned() => Ok((time::Instant::now() < deadline).then(||
            AuthMobilitySessionMutationLease { _guard: guard, shutdown: state.shutdown.clone() }
        )),
    }
}

#[derive(Clone, Debug)]
pub struct CreateLoginSessionInput {
    pub auth_method: String,
    pub auth_provider_name: Option<String>,
    pub credential_id: String,
    pub credential_name: String,
    pub totp_id: String,
    pub linked_totp_name: Option<String>,
    pub totp_credential: Option<TotpCredential>,
    pub client_ip: String,
    pub user_agent: String,
    pub remember_me: bool,
}

#[derive(Clone, Debug)]
pub struct CreatedLoginSession {
    pub session_id: String,
    pub cookie_max_age_seconds: i64,
    pub grant_type: String,
    pub expires_at: String,
    pub whitelist_record_id: Option<String>,
    pub post_login_ip_grant_mode: Option<String>,
    pub session_comment: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AuthMobilityRestoreIdentity<'a> {
    pub session_id: Option<&'a str>,
    pub fnos_token: Option<&'a str>,
    pub trim_media_token: Option<&'a str>,
    pub app_binding: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AuthMobilityRestoreResult {
    pub success: bool,
    pub grant_type: Option<&'static str>,
}

#[derive(Clone, Debug)]
struct AuthCredentialSettings {
    session_ttl_seconds: i64,
    remember_me_ttl_seconds: i64,
    expiration: SessionExpirationSettings,
    post_login_ip_grant_mode: String,
    post_login_ip_grant_ttl_seconds: i64,
    session_ip_mobility_enabled: bool,
    session_ip_mobility_window_seconds: i64,
}

pub fn start_auth_mobility_tasks(state: AppState) {
    let task_state = state.clone();
    state.spawn_background("auth-mobility-maintenance", async move {
        loop {
            let enabled = task_state
                .storage
                .store
                .get_config()
                .await
                .map(|config| {
                    AuthCredentialSettings::from_config(&config).session_ip_mobility_enabled
                })
                .unwrap_or(true);
            if !enabled {
                tokio::select! {
                    _ = task_state.shutdown.cancelled() => break,
                    _ = task_state.auth_mobility_notify.notified() => continue,
                }
            }
            tokio::select! {
                _ = task_state.shutdown.cancelled() => break,
                _ = task_state.auth_mobility_notify.notified() => continue,
                _ = time::sleep(std::time::Duration::from_secs(
                    AUTH_MOBILITY_MAINTENANCE_INTERVAL_SECONDS,
                )) => {}
            }
            let operation = task_state
                .storage
                .store
                .diagnostics()
                .scope("task", "auth_mobility.maintenance");
            tokio::select! {
                _ = task_state.shutdown.cancelled() => break,
                result = maintain_session_active_ips(&task_state) => {
                    operation.finish(result.is_ok(), None);
                    if let Err(error) = result {
                        tracing::warn!(%error, "auth mobility active IP maintenance failed");
                    }
                }
            }
        }
    });
}

struct RecordSessionActiveIpArgs<'a> {
    state: &'a AppState,
    session_id: &'a str,
    session: Option<&'a LoginSession>,
    client_ip: &'a str,
    source: &'a str,
    ip_location: Option<&'a str>,
    whitelist_record_id: Option<&'a str>,
    settings: Option<&'a AuthCredentialSettings>,
    sync_reason: &'a str,
    schedule_sync: bool,
}

struct PruneOptions<'a> {
    keep_ip: Option<&'a str>,
    schedule_sync: bool,
}

impl AuthCredentialSettings {
    fn from_config(config: &Value) -> Self {
        let raw = config
            .get("auth_credential_settings")
            .unwrap_or(&Value::Null);
        Self::from_raw_with_legacy(raw, legacy_auto_add_whitelist_on_login(config))
    }

    fn from_raw(raw: &Value) -> Self {
        Self::from_raw_with_legacy(raw, None)
    }

    fn from_raw_with_legacy(raw: &Value, legacy_auto_add_whitelist_on_login: Option<bool>) -> Self {
        let session_ttl_seconds = bounded_int_like_node(
            raw,
            "session_ttl_seconds",
            DEFAULT_SESSION_TTL_SECONDS,
            60,
            MAX_AUTH_TTL_SECONDS,
        );
        let remember_me_ttl_seconds = bounded_int_like_node(
            raw,
            "remember_me_ttl_seconds",
            DEFAULT_REMEMBER_ME_TTL_SECONDS,
            session_ttl_seconds,
            MAX_AUTH_TTL_SECONDS,
        );
        let post_login_ip_grant_mode =
            match raw.get("post_login_ip_grant_mode").and_then(Value::as_str) {
                Some("disabled") => "disabled",
                Some("custom") => "custom",
                Some("follow_session") => "follow_session",
                _ if legacy_auto_add_whitelist_on_login == Some(false) => "disabled",
                _ => "follow_session",
            }
            .to_string();
        let post_login_ip_grant_ttl_seconds = if post_login_ip_grant_mode == "custom" {
            bounded_int_like_node(
                raw,
                "post_login_ip_grant_ttl_seconds",
                DEFAULT_POST_LOGIN_IP_GRANT_TTL_SECONDS,
                60,
                MAX_AUTH_TTL_SECONDS,
            )
        } else {
            DEFAULT_POST_LOGIN_IP_GRANT_TTL_SECONDS
        };
        let session_ip_mobility_window_seconds = bounded_int_like_node(
            raw,
            "session_ip_mobility_window_seconds",
            DEFAULT_SESSION_IP_MOBILITY_WINDOW_SECONDS,
            60,
            24 * 3600,
        );
        Self {
            session_ttl_seconds,
            remember_me_ttl_seconds,
            expiration: SessionExpirationSettings::from_raw(raw),
            post_login_ip_grant_mode,
            post_login_ip_grant_ttl_seconds,
            session_ip_mobility_enabled: raw
                .get("session_ip_mobility_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            session_ip_mobility_window_seconds,
        }
    }
}

fn legacy_auto_add_whitelist_on_login(config: &Value) -> Option<bool> {
    config
        .pointer("/subdomain_mode/auto_add_whitelist_on_login")
        .and_then(Value::as_bool)
}

fn bounded_int_like_node(value: &Value, key: &str, fallback: i64, min: i64, max: i64) -> i64 {
    value
        .get(key)
        .and_then(parse_int_like_node)
        .unwrap_or(fallback)
        .clamp(min, max)
}

fn parse_int_like_node(value: &Value) -> Option<i64> {
    let raw = match value {
        Value::Null => return None,
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(_) | Value::Object(_) => return None,
    };
    crate::node_compat::parse_i64_prefix_trim_start(&raw)
}

fn auto_ip_grant_comment(config: &Value) -> String {
    let locale = config
        .pointer("/locale/default_locale")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_LOCALE);
    Translator::new(locale).t("auth.autoIpGrantComment")
}

fn normalize_auto_ip_grant_comment(value: Option<&str>, config: &Value) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_auto_ip_grant_comment(trimmed) {
        Some(auto_ip_grant_comment(config))
    } else {
        Some(trimmed.to_string())
    }
}

pub(crate) fn is_auto_ip_grant_comment(value: &str) -> bool {
    matches!(
        value.trim(),
        "登录后自动授权"
            | "登入後自動授權"
            | "Automatically authorized after sign-in"
            | "로그인 후 자동 승인됨"
            | "ログイン後自動認証"
            | "server.auth.autoIpGrantComment"
    )
}

fn is_totp_subdomain_access_restricted(value: &Value) -> bool {
    value.get("mode").and_then(Value::as_str) == Some("custom")
}

fn credential_has_stream_access(value: &Value) -> bool {
    value.get("mode").and_then(Value::as_str) != Some("custom")
        || value
            .get("streams")
            .and_then(Value::as_array)
            .is_some_and(|streams| !streams.is_empty())
}

fn stream_access_expires_at(
    settings: &AuthCredentialSettings,
    session_expires_at: &str,
    credential_access: &Value,
) -> Option<String> {
    if settings.post_login_ip_grant_mode == "disabled"
        || !credential_has_stream_access(credential_access)
    {
        return None;
    }
    if settings.post_login_ip_grant_mode == "follow_session" {
        return Some(session_expires_at.to_string());
    }
    let remaining_session_seconds = time_utils::parse_iso_ms(session_expires_at)
        .map(|expires_at| {
            expires_at
                .saturating_sub(time_utils::now_ms())
                .saturating_add(999)
                .div_euclid(1000)
        })
        .unwrap_or(settings.post_login_ip_grant_ttl_seconds);
    Some(time_utils::iso_after_seconds(
        settings
            .post_login_ip_grant_ttl_seconds
            .min(remaining_session_seconds)
            .max(1),
    ))
}

fn is_follow_session_auto_grant(session: &LoginSession) -> bool {
    session.grant_type.as_deref() == Some("login_ip_grant")
        && session.post_login_ip_grant_mode.as_deref() == Some("follow_session")
}

fn binding_owner_session_id(value: &Value) -> Option<String> {
    value
        .get("ownerSessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn binding_whitelist_record_id(value: &Value) -> Option<String> {
    value
        .get("whitelistRecordId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn mobility_touch_is_fresh(last_seen_at: i64, now: i64, interval_seconds: i64) -> bool {
    last_seen_at > 0 && now >= last_seen_at && now - last_seen_at < interval_seconds.max(1)
}

fn mobility_binding_touch_is_fresh(
    binding: &Value,
    current_ip: &str,
    owner_session_id: &str,
    now: i64,
) -> bool {
    binding_owner_session_id(binding).as_deref() == Some(owner_session_id)
        && binding
            .get("currentIp")
            .and_then(Value::as_str)
            .is_some_and(|value| {
                normalized_or_trimmed_ip(value) == normalized_or_trimmed_ip(current_ip)
            })
        && mobility_touch_is_fresh(
            parse_iso_unix(binding.get("lastSeenAt").and_then(Value::as_str)).unwrap_or_default(),
            now,
            AUTH_ACTIVITY_TOUCH_MIN_INTERVAL_SECONDS,
        )
}

fn clear_binding_owner_session(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.remove("ownerSessionId");
    }
}

fn set_binding_last_seen(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert("lastSeenAt".to_string(), json!(time_utils::now_iso()));
    }
}

fn build_or_update_mobility_binding(
    existing: Option<Value>,
    subject_type: &str,
    subject_key: &str,
    current_ip: &str,
    expire_at: Option<i64>,
    owner_session_id: Option<&str>,
    whitelist_record_id: Option<String>,
) -> Value {
    let now_iso = time_utils::now_iso();
    let mut object: Map<String, Value> = existing
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    object.insert("version".to_string(), json!(1));
    object.insert(
        "subjectType".to_string(),
        Value::String(subject_type.to_string()),
    );
    object.insert(
        "subjectHash".to_string(),
        Value::String(auth_mobility_subject_hash(subject_type, subject_key)),
    );
    object.insert(
        "currentIp".to_string(),
        Value::String(current_ip.to_string()),
    );
    object.insert(
        "expireAt".to_string(),
        expire_at.map_or(Value::Null, |value| json!(value)),
    );
    object
        .entry("createdAt".to_string())
        .or_insert_with(|| Value::String(now_iso.clone()));
    object.insert("lastSeenAt".to_string(), Value::String(now_iso));
    if let Some(owner_session_id) = owner_session_id.filter(|value| !value.trim().is_empty()) {
        object.insert(
            "ownerSessionId".to_string(),
            Value::String(owner_session_id.to_string()),
        );
    } else {
        object.remove("ownerSessionId");
    }
    if let Some(whitelist_record_id) = whitelist_record_id.filter(|value| !value.trim().is_empty())
    {
        object.insert(
            "whitelistRecordId".to_string(),
            Value::String(whitelist_record_id),
        );
    } else {
        object.remove("whitelistRecordId");
    }
    Value::Object(object)
}

fn normalized_or_trimmed_ip(value: &str) -> String {
    normalize_session_client_ip(value)
}

pub(crate) fn session_ip_matches(session: &LoginSession, client_ip: &str) -> bool {
    let normalized_client_ip = normalized_or_trimmed_ip(client_ip);
    !normalized_client_ip.is_empty()
        && normalized_or_trimmed_ip(&session.ip) == normalized_client_ip
}

async fn cached_ip_location(state: &AppState, ip: &str) -> Option<String> {
    if ip.is_empty() {
        return None;
    }
    state
        .storage
        .store
        .get_ip_location_cache_for_authorization(ip)
        .await
        .ok()
        .flatten()
        .and_then(|value| {
            value
                .get("raw")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string)
        })
}

mod active_ips;
mod cleanup;
mod events;
mod login;
mod renewal;
mod restore;
mod trusted_sync;

use active_ips::{
    active_ip_touch_is_fresh_for_session, initialize_login_session_mobility_metadata,
    maintain_session_active_ips, parse_active_ip_detail, prune_session_active_ips,
    record_browser_session_login, record_session_active_ip, register_login_session,
};
#[cfg(test)]
pub use cleanup::should_revoke_custom_post_login_ip_grant;
pub use cleanup::{
    clear_auto_ip_grants_for_auth_credential, clear_auto_ip_grants_for_totp_credential,
    destroy_session, destroy_sessions_for_auth_credential, destroy_sessions_for_auth_method,
    destroy_sessions_for_totp_credential, list_session_whitelist_record_ids,
    reconcile_all_stream_access_grants, reconcile_session_ip_mobility_policy,
    reconcile_stream_access_grants_for_auth_credential,
    reconcile_stream_access_grants_for_totp_credential, revoke_custom_post_login_ip_grant,
    revoke_login_session,
};
use events::*;
pub use login::create_login_session;
pub(crate) use renewal::{renew_browser_session, schedule_follow_session_grant_renewal};
use restore::resolve_bootstrap_owner;
pub use restore::try_restore_access;
pub(crate) use restore::{list_active_sessions_by_ip, list_stream_access_sessions_by_ip};
#[cfg(test)]
use trusted_sync::sync_browser_session_ip;
pub(crate) use trusted_sync::sync_browser_session_ip_with_session;
pub use trusted_sync::sync_trusted_request;

#[cfg(test)]
mod tests;

pub(crate) fn active_window_seconds(config: &Value) -> i64 {
    AuthCredentialSettings::from_config(config).session_ip_mobility_window_seconds
}

pub(crate) fn enabled_window(config: &Value) -> Option<i64> {
    let settings = AuthCredentialSettings::from_config(config);
    settings
        .session_ip_mobility_enabled
        .then_some(settings.session_ip_mobility_window_seconds)
}
