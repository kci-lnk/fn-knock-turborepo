//! Global Web Terminal feature switch, independent of SSH target credentials.
use std::sync::Arc;

use axum::{extract::FromRequestParts, http::request::Parts, response::Response};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedRwLockReadGuard, RwLock};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    domain::{TerminalError, TerminalErrorCode, TerminalResult},
    http::terminal_error,
    lan::Origin,
};
use crate::state::AppState;

const SETTINGS_KEY: &str = "fn_knock:terminal:feature-settings-v2";

#[derive(Default)]
pub(super) struct AccessRuntime {
    pub(super) network: super::lan::NetworkCache,
    pub policy: Arc<RwLock<()>>,
}

#[derive(Serialize, Deserialize)]
struct StoredSettings {
    enabled: bool,
    revision: String,
    #[serde(
        default,
        rename = "lanOnly",
        skip_serializing_if = "std::ops::Not::not"
    )]
    lan_only: bool,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            revision: "initial".into(),
            lan_only: false,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebTerminalSettings {
    pub enabled: bool,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lan_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_change_lan_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lan_source_unavailable: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
pub struct WebTerminalSettingsInput {
    pub enabled: bool,
    pub revision: String,
    #[serde(rename = "lanOnly")]
    pub lan_only: Option<bool>,
}

fn internal(error: impl std::fmt::Display) -> TerminalError {
    tracing::warn!(%error, "terminal feature storage operation failed");
    TerminalError::internal("terminal feature operation failed")
}

async fn settings(state: &AppState) -> TerminalResult<StoredSettings> {
    let value = state
        .storage
        .store
        .get_string_value(SETTINGS_KEY)
        .await
        .map_err(internal)?;
    // Unknown legacy password fields are deliberately ignored, including invalid
    // old hashes: they must never prevent use of an enabled terminal.
    let settings = match value {
        Some(value) => serde_json::from_str::<StoredSettings>(&value).map_err(internal)?,
        None => StoredSettings::default(),
    };
    if settings.revision.is_empty() {
        return Err(TerminalError::internal(
            "terminal feature settings are invalid",
        ));
    }
    Ok(settings)
}

fn lan_required() -> TerminalError {
    TerminalError::new(
        TerminalErrorCode::TerminalLanRequired,
        "direct LAN access required",
    )
}

pub(super) struct SettingsOrigin(pub(super) Origin);

impl StoredSettings {
    fn for_request(self, origin: Origin, direct: bool) -> WebTerminalSettings {
        let supported = !matches!(origin, Origin::Unsupported);
        WebTerminalSettings {
            enabled: self.enabled,
            revision: self.revision,
            lan_only: supported.then_some(self.lan_only),
            can_change_lan_only: supported.then_some(direct),
            lan_source_unavailable: supported.then_some(matches!(origin, Origin::Unknown)),
        }
    }
}

impl FromRequestParts<AppState> for SettingsOrigin {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let origin = Self(Origin::observed(state, parts));
        // Deny a restricted PATCH even before parsing the body. Recheck after
        // acquiring the writer, since the policy can change while the body arrives.
        if parts.method == axum::http::Method::PATCH
            && settings(state).await.map_err(terminal_error)?.lan_only
            && !origin.0.direct(state).await
        {
            return Err(terminal_error(lan_required()));
        }
        Ok(origin)
    }
}

pub(super) async fn read_settings(
    state: &AppState,
    origin: SettingsOrigin,
) -> TerminalResult<WebTerminalSettings> {
    let _guard = state.terminal.access.policy.read().await;
    let value = settings(state).await?;
    let direct = origin.0.direct(state).await;
    if value.lan_only && !direct {
        return Err(lan_required());
    }
    Ok(value.for_request(origin.0, direct))
}

pub(super) async fn update(
    state: &AppState,
    input: WebTerminalSettingsInput,
    origin: SettingsOrigin,
) -> TerminalResult<WebTerminalSettings> {
    // Once accepted, persistence and runtime cleanup have one application-owned
    // lifetime. Dropping the HTTP response must not interrupt a disable operation.
    let guard = state.terminal.access.policy.clone().write_owned().await;
    let task_state = state.clone();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    state.spawn_background("terminal-feature-update", async move {
        let _guard = guard;
        let result = update_locked(&task_state, input, origin).await;
        let _ = sender.send(result);
    });
    receiver.await.map_err(internal)?
}

async fn update_locked(
    state: &AppState,
    input: WebTerminalSettingsInput,
    origin: SettingsOrigin,
) -> TerminalResult<WebTerminalSettings> {
    let mut value = settings(state).await?;
    let requested = input.lan_only.unwrap_or(value.lan_only);
    let direct = origin.0.direct_for_write(state).await;
    if (value.lan_only || requested) && !direct {
        return Err(lan_required());
    }
    let tightening = !value.lan_only && requested;
    if input.revision != value.revision {
        return Err(TerminalError::new(
            TerminalErrorCode::Conflict,
            "terminal settings changed; refresh and retry",
        ));
    }
    if value.enabled != input.enabled || requested != value.lan_only {
        value.revision = Uuid::new_v4().to_string();
    }
    value.enabled = input.enabled;
    value.lan_only = requested;
    state
        .storage
        .store
        .set_json_value(
            SETTINGS_KEY,
            &serde_json::to_value(&value).map_err(internal)?,
        )
        .await
        .map_err(internal)?;
    if !value.enabled {
        state.terminal.shutdown_all().await;
    } else if tightening {
        state.terminal.revoke_all_connections().await;
    }
    Ok(value.for_request(origin.0, direct))
}

/// Remove retired credentials while retaining the saved switch and revision.
/// Maintenance retries this after storage failures and also handles old backups.
pub(super) async fn cleanup_retired_password(state: &AppState) -> TerminalResult<()> {
    if let Some(raw) = state
        .storage
        .store
        .get_json_value(SETTINGS_KEY)
        .await
        .map_err(internal)?
        && raw.get("password").is_some()
    {
        let _guard = state.terminal.access.policy.write().await;
        let value = settings(state).await?;
        state
            .storage
            .store
            .set_json_value(
                SETTINGS_KEY,
                &serde_json::to_value(value).map_err(internal)?,
            )
            .await
            .map_err(internal)?;
    }
    let grants = state
        .storage
        .store
        .scan_keys("fn_knock:terminal:access-grant:", 200)
        .await
        .map_err(internal)?;
    state
        .storage
        .store
        .delete_keys(&grants)
        .await
        .map_err(internal)
}

/// Held until the handler returns, including output polls and connection creation.
pub(super) struct TerminalAccess {
    _guard: OwnedRwLockReadGuard<()>,
}
impl FromRequestParts<AppState> for TerminalAccess {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let guard = state.terminal.access.policy.clone().read_owned().await;
        let current = settings(state).await.map_err(terminal_error)?;
        if current.lan_only && !Origin::observed(state, parts).direct(state).await {
            return Err(terminal_error(lan_required()));
        }
        if !current.enabled {
            return Err(terminal_error(TerminalError::new(
                TerminalErrorCode::FeatureDisabled,
                "web terminal is disabled",
            )));
        }
        Ok(Self { _guard: guard })
    }
}

// Maintenance must hold this through commit or rollback. Never allow the
// imported image (including a missing or expiring record) to choose LAN policy.
pub(crate) async fn maintenance_guard(state: &AppState) -> tokio::sync::OwnedRwLockWriteGuard<()> {
    state.terminal.access.policy.clone().write_owned().await
}

pub(crate) async fn preserve_on_import(
    state: &AppState,
    entries: &mut Vec<serde_json::Value>,
) -> anyhow::Result<()> {
    let local = settings(state)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let mut restored = StoredSettings::default();
    let mut found = false;
    for entry in entries.iter().filter(|e| e["key"] == SETTINGS_KEY) {
        let raw = entry["value"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("invalid terminal settings backup"))?;
        restored = serde_json::from_str(raw)?;
        found = true;
    }
    if found || local.lan_only {
        entries.retain(|e| e["key"] != SETTINGS_KEY);
        restored.lan_only = local.lan_only;
        restored.revision = Uuid::new_v4().to_string();
        entries.push(
            serde_json::json!({"type":"string","key":SETTINGS_KEY,"ttl_ms":null,
            "value": serde_json::to_string(&restored)?}),
        );
    }
    Ok(())
}

pub(crate) async fn clear_preserving_policy(state: &AppState) -> anyhow::Result<usize> {
    let local = settings(state)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let retained = if local.lan_only {
        let reset = StoredSettings {
            lan_only: true,
            revision: Uuid::new_v4().to_string(),
            ..Default::default()
        };
        Some((SETTINGS_KEY, serde_json::to_string(&reset)?))
    } else {
        None
    };
    Ok(state
        .storage
        .store
        .clear_keys_with_retained_value(retained)
        .await?)
}

#[cfg(test)]
mod tests;
