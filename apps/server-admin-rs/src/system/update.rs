use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    app_version::{APP_GITHUB_URL, APP_LOCAL_VERSION},
    i18n::Translator,
    memory, response, runtime_profile,
    state::AppState,
    system_events, time_utils,
    version_utils::compare_version,
};

const OTA_LATEST_URL: &str = "https://cor.fnknock.cn/latest.json";
const UPDATE_PENDING_KEY: &str = "fn_knock:update:pending";
const UPDATE_CONFIRM_KEY: &str = "fn_knock:update:confirm";
const UPDATE_PENDING_TTL_SECONDS: usize = 7 * 24 * 60 * 60;
const UPDATE_CONFIRM_TTL_SECONDS: usize = 7 * 24 * 60 * 60;
const UPDATE_CHECK_TIMEOUT_MS: u64 = 8_000;
const MAX_UPDATE_MANIFEST_RESPONSE_BYTES: usize = 1024 * 1024;
const UPDATE_DOWNLOAD_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_UPDATE_CRON: &str = "0 0 */2 * *";
const DEFAULT_UPDATE_INTERVAL_SECONDS: u64 = 2 * 24 * 60 * 60;

static UPDATE_MANAGER: OnceLock<UpdateManager> = OnceLock::new();

#[derive(Debug, PartialEq, Eq)]
enum ManifestError {
    FormatInvalid,
    MissingVersion,
    MissingUpdateAvailable,
    MissingForceUpdate,
    MissingDownloadUrl,
    Arm64FieldsIncomplete,
    FieldInvalid(String),
}

impl ManifestError {
    fn localized(&self, translator: &Translator) -> String {
        match self {
            Self::FormatInvalid => update_manager_text(translator, "manifestFormatInvalid"),
            Self::MissingVersion => update_manager_text(translator, "manifestMissingVersion"),
            Self::MissingUpdateAvailable => {
                update_manager_text(translator, "manifestMissingUpdateAvailable")
            }
            Self::MissingForceUpdate => {
                update_manager_text(translator, "manifestMissingForceUpdate")
            }
            Self::MissingDownloadUrl => {
                update_manager_text(translator, "manifestMissingDownloadUrl")
            }
            Self::Arm64FieldsIncomplete => {
                update_manager_text(translator, "manifestArm64FieldsIncomplete")
            }
            Self::FieldInvalid(field) => update_manager_text_params(
                translator,
                "manifestFieldInvalid",
                &[("field", field.clone())],
            ),
        }
    }

    fn fallback(&self) -> String {
        match self {
            Self::FormatInvalid => "update manifest format is invalid".to_string(),
            Self::MissingVersion => "update manifest is missing version".to_string(),
            Self::MissingUpdateAvailable => {
                "update manifest is missing update_available".to_string()
            }
            Self::MissingForceUpdate => "update manifest is missing force_update".to_string(),
            Self::MissingDownloadUrl => "update manifest is missing download_url".to_string(),
            Self::Arm64FieldsIncomplete => {
                "update manifest arm64 package fields are incomplete".to_string()
            }
            Self::FieldInvalid(field) => format!("update manifest field {field} is invalid"),
        }
    }
}

#[derive(Debug)]
enum UpdateCheckError {
    Message(String),
    HttpStatus(u16),
    Manifest(ManifestError),
}

impl UpdateCheckError {
    fn message(&self, translator: Option<&Translator>) -> String {
        match (self, translator) {
            (Self::Message(message), _) => message.clone(),
            (Self::HttpStatus(status), Some(translator)) => update_manager_text_params(
                translator,
                "checkHttpFailed",
                &[("status", status.to_string())],
            ),
            (Self::HttpStatus(status), None) => {
                format!("update check failed with HTTP status {status}")
            }
            (Self::Manifest(error), Some(translator)) => error.localized(translator),
            (Self::Manifest(error), None) => error.fallback(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct OtaManifest {
    version: String,
    update_available: bool,
    force_update: bool,
    download_url: String,
    sha256: String,
    download_url_arm64: String,
    sha256_arm64: String,
    release_notes: String,
}

#[derive(Clone, Debug)]
struct ResolvedPackage {
    architecture: &'static str,
    download_url: String,
    sha256: String,
}

#[derive(Clone, Debug, Serialize)]
struct DownloadState {
    status: String,
    percent: i64,
    #[serde(rename = "downloadedBytes")]
    downloaded_bytes: i64,
    #[serde(rename = "totalBytes")]
    total_bytes: Option<i64>,
    error: Option<String>,
    #[serde(rename = "targetVersion")]
    target_version: Option<String>,
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            status: "idle".to_string(),
            percent: 0,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            target_version: None,
        }
    }
}

#[derive(Default)]
struct UpdateInner {
    latest_manifest: Option<OtaManifest>,
    update_enabled: bool,
    has_update: bool,
    force_update: bool,
    last_checked_at: Option<i64>,
    check_error: Option<String>,
    check_in_progress: bool,
    download_in_progress: bool,
    install_in_progress: bool,
    downloaded_path: Option<PathBuf>,
    downloaded_sha256: Option<String>,
    confirmed_pending_on_boot: bool,
    download: DownloadState,
}

struct UpdateManager {
    updates_dir: PathBuf,
    package_download_dir: PathBuf,
    install_log_path: PathBuf,
    install_env_path: PathBuf,
    #[cfg(test)]
    test_manifest_url: Option<String>,
    inner: Mutex<UpdateInner>,
}

struct InstallReservation<'a> {
    manager: &'a UpdateManager,
}

impl Drop for InstallReservation<'_> {
    fn drop(&mut self) {
        self.manager.inner_guard().install_in_progress = false;
    }
}

pub fn update_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(status))
        .routes(routes!(check))
        .routes(routes!(download))
        .routes(routes!(install))
        .routes(routes!(check_and_download))
        .routes(routes!(confirm))
}

fn update_route_text(translator: &Translator, key: &str) -> String {
    translator.t(&format!("server.updateRoutes.{key}"))
}

fn update_manager_text(translator: &Translator, key: &str) -> String {
    translator.t(&format!("server.updateManager.{key}"))
}

fn update_manager_text_params(
    translator: &Translator,
    key: &str,
    params: &[(&str, String)],
) -> String {
    translator.t_params(&format!("server.updateManager.{key}"), params)
}

pub fn start_update_tasks(state: AppState) {
    let update_manager = manager(&state);
    update_manager.ensure_dirs();
    let task_state = state.clone();
    state.spawn_background("update-check", async move {
        let update_manager = manager(&task_state);
        tokio::select! {
            _ = task_state.shutdown.cancelled() => return,
            result = update_manager.ensure_confirm_by_pending(&task_state) => {
                if let Err(error) = result {
                    tracing::warn!(%error, "failed to prepare update confirmation on boot");
                }
            }
        }
        tokio::select! {
            _ = task_state.shutdown.cancelled() => return,
            result = update_manager.check_now_background(task_state.clone(), "startup") => {
                if let Err(error) = result {
                    tracing::warn!(%error, "startup update check failed");
                }
            }
        }

        let mut interval = time::interval(update_check_interval());
        interval.tick().await;
        loop {
            tokio::select! {
                _ = task_state.shutdown.cancelled() => break,
                _ = interval.tick() => {}
            }
            let lock_result = tokio::select! {
                _ = task_state.shutdown.cancelled() => break,
                result = task_state.storage.store.set_lock_if_not_exists("ota-update-check", 600) => result,
            };
            match lock_result {
                Ok(true) => {
                    tokio::select! {
                        _ = task_state.shutdown.cancelled() => break,
                        result = manager(&task_state).check_now_background(task_state.clone(), "cron") => {
                            if let Err(error) = result {
                                tracing::warn!(%error, "scheduled update check failed");
                            }
                        }
                    }
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "failed to acquire update check lock"),
            }
        }
    });
}

#[utoipa::path(
    get,
    path = "/api/admin/update/status",
    tag = "update",
    operation_id = "get_api_admin_update_status",
    responses((status = 200, description = "Current self-update status"))
)]
async fn status(State(state): State<AppState>) -> Response {
    let manager = manager(&state);
    status_with_manager(state, manager).await
}

async fn status_with_manager(state: AppState, manager: &UpdateManager) -> Response {
    let translator = Translator::from_state(&state).await;
    match manager.status(&state).await {
        Ok(data) => response::ok(data).into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to load update status");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                update_route_text(&translator, "loadStatusFailed"),
            )
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/update/check",
    tag = "update",
    operation_id = "post_api_admin_update_check",
    responses((status = 200, description = "Self-update status after a manual check"))
)]
async fn check(State(state): State<AppState>) -> Response {
    let manager = manager(&state);
    check_with_manager(state, manager).await
}

async fn check_with_manager(state: AppState, manager: &UpdateManager) -> Response {
    if let Err(error) = manager.check_now_localized(state.clone(), "manual").await {
        tracing::warn!(%error, "manual update check failed");
    }
    status_with_manager(state, manager).await
}

#[utoipa::path(
    post,
    path = "/api/admin/update/download",
    tag = "update",
    operation_id = "post_api_admin_update_download",
    responses((status = 200, description = "Self-update status after download starts"))
)]
async fn download(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    if !self_update_available(&state) {
        return response::error(
            StatusCode::FORBIDDEN,
            self_update_unavailable_message(&state, &translator),
        );
    }
    let manager = manager(&state);
    match manager.trigger_download(state.clone()).await {
        Ok(()) => match manager.status(&state).await {
            Ok(data) => Json(json!({
                "success": true,
                "message": update_route_text(&translator, "downloadStarted"),
                "data": data
            }))
            .into_response(),
            Err(error) => {
                tracing::warn!(%error, "failed to load status after update download start");
                response::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    update_route_text(&translator, "loadStatusFailed"),
                )
            }
        },
        Err(message) => response::error(StatusCode::BAD_REQUEST, message),
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/update/install",
    tag = "update",
    operation_id = "post_api_admin_update_install",
    responses((status = 200, description = "Self-update installation was started"))
)]
async fn install(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    if !self_update_available(&state) {
        return response::error(
            StatusCode::FORBIDDEN,
            self_update_unavailable_message(&state, &translator),
        );
    }
    let manager = manager(&state);
    match manager.trigger_install(&state).await {
        Ok(()) => response::success_message(update_route_text(&translator, "installStarted"))
            .into_response(),
        Err(message) => response::error(StatusCode::BAD_REQUEST, message),
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/update/check-and-download",
    tag = "update",
    operation_id = "post_api_admin_update_check_and_download",
    responses((status = 200, description = "Self-update status after check and download start"))
)]
async fn check_and_download(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    if !self_update_available(&state) {
        return response::error(
            StatusCode::FORBIDDEN,
            self_update_unavailable_message(&state, &translator),
        );
    }
    let manager = manager(&state);
    if let Err(error) = manager
        .check_now_localized(state.clone(), "manual-check-and-download")
        .await
    {
        tracing::warn!(%error, "check-and-download update check failed");
    }
    match manager.trigger_download(state.clone()).await {
        Ok(()) => match manager.status(&state).await {
            Ok(data) => Json(json!({
                "success": true,
                "message": update_route_text(&translator, "checkAndDownloadStarted"),
                "data": data
            }))
            .into_response(),
            Err(error) => {
                tracing::warn!(%error, "failed to load status after check-and-download");
                response::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    update_route_text(&translator, "loadStatusFailed"),
                )
            }
        },
        Err(message) => response::error(StatusCode::BAD_REQUEST, message),
    }
}

#[utoipa::path(
    get,
    path = "/api/admin/update/confirm",
    tag = "update",
    operation_id = "get_api_admin_update_confirm",
    responses((status = 200, description = "Pending self-update confirmation, if any"))
)]
async fn confirm(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    let manager = manager(&state);
    match manager.consume_confirm_message(&state).await {
        Ok(data) => response::ok(data.unwrap_or(Value::Null)).into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to consume update confirm message");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                update_route_text(&translator, "loadConfirmationFailed"),
            )
        }
    }
}

impl UpdateManager {
    fn new(data_dir: &Path) -> Self {
        let updates_dir = data_dir.join("updates");
        let package_download_dir = PathBuf::from("/tmp/fn-knock-updates");
        let install_log_path = updates_dir.join("install.log");
        let install_env_path = updates_dir.join("install.env");
        Self {
            updates_dir,
            package_download_dir,
            install_log_path,
            install_env_path,
            #[cfg(test)]
            test_manifest_url: None,
            inner: Mutex::new(UpdateInner::default()),
        }
    }

    #[cfg(test)]
    fn new_with_manifest_url(data_dir: &Path, manifest_url: String) -> Self {
        let mut manager = Self::new(data_dir);
        manager.test_manifest_url = Some(manifest_url);
        manager
    }

    fn ensure_dirs(&self) {
        let _ = fs::create_dir_all(&self.updates_dir);
        let _ = fs::create_dir_all(&self.package_download_dir);
    }

    fn inner_guard(&self) -> MutexGuard<'_, UpdateInner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    async fn status(&self, state: &AppState) -> anyhow::Result<Value> {
        self.ensure_confirm_by_pending(state).await?;
        let inner = self.inner_guard();
        Ok(json!({
            "githubUrl": APP_GITHUB_URL,
            "localVersion": APP_LOCAL_VERSION,
            "latest": inner.latest_manifest,
            "updateEnabled": inner.update_enabled,
            "hasUpdate": inner.has_update,
            "forceUpdate": inner.force_update,
            "check": {
                "lastCheckedAt": inner.last_checked_at,
                "error": inner.check_error,
            },
            "download": inner.download,
        }))
    }

    async fn check_now_background(&self, state: AppState, reason: &str) -> anyhow::Result<()> {
        self.check_now(state, reason, false).await
    }

    async fn check_now_localized(&self, state: AppState, reason: &str) -> anyhow::Result<()> {
        self.check_now(state, reason, true).await
    }

    async fn check_now(
        &self,
        state: AppState,
        reason: &str,
        localize_errors: bool,
    ) -> anyhow::Result<()> {
        let should_run = {
            let mut inner = self.inner_guard();
            if inner.check_in_progress {
                false
            } else {
                inner.check_in_progress = true;
                true
            }
        };

        if !should_run {
            loop {
                if !self.inner_guard().check_in_progress {
                    return Ok(());
                }
                time::sleep(Duration::from_millis(50)).await;
            }
        }

        let result = self.check_now_inner(&state, reason, localize_errors).await;
        {
            let mut inner = self.inner_guard();
            inner.check_in_progress = false;
        }
        memory::trim_allocated_memory();
        result
    }

    async fn check_now_inner(
        &self,
        state: &AppState,
        reason: &str,
        localize_errors: bool,
    ) -> anyhow::Result<()> {
        match self.fetch_manifest().await {
            Ok(manifest) => {
                let previous = {
                    let inner = self.inner_guard();
                    (inner.latest_manifest.clone(), inner.has_update)
                };
                let has_update = manifest.update_available
                    && compare_version(&manifest.version, APP_LOCAL_VERSION) > 0;
                if has_update {
                    let translator = Translator::from_state(state).await;
                    self.resolve_manifest_package(&manifest, &translator)
                        .map_err(anyhow::Error::msg)?;
                }
                let force_update = has_update && manifest.force_update;
                let should_publish_update_event = {
                    let mut inner = self.inner_guard();
                    let stale_download = inner
                        .download
                        .target_version
                        .as_ref()
                        .is_some_and(|version| version != &manifest.version)
                        && !inner.download_in_progress
                        && !inner.install_in_progress
                        && !matches!(inner.download.status.as_str(), "downloading" | "installing");
                    if stale_download {
                        inner.download = DownloadState::default();
                        inner.downloaded_path = None;
                        inner.downloaded_sha256 = None;
                    }
                    inner.latest_manifest = Some(manifest.clone());
                    inner.last_checked_at = Some(time_utils::now_ms());
                    inner.check_error = None;
                    inner.update_enabled = manifest.update_available;
                    inner.has_update = has_update;
                    inner.force_update = force_update;

                    has_update
                        && (!previous.1
                            || previous
                                .0
                                .as_ref()
                                .is_none_or(|old| old.version != manifest.version))
                };

                if should_publish_update_event {
                    tracing::info!(
                        version = manifest.version,
                        force_update = manifest.force_update,
                        reason,
                        "application update is available"
                    );
                    if let Err(error) = system_events::publish_app_update_available_event(
                        state,
                        APP_LOCAL_VERSION,
                        &manifest.version,
                        manifest.force_update,
                        &manifest.release_notes,
                        reason,
                    )
                    .await
                    {
                        tracing::warn!(
                            %error,
                            version = manifest.version,
                            "failed to publish app update available event"
                        );
                    }
                }
            }
            Err(error) => {
                let translator = if localize_errors {
                    Some(Translator::from_state(state).await)
                } else {
                    None
                };
                let error = error.message(translator.as_ref());
                let mut inner = self.inner_guard();
                inner.check_error = Some(error.clone());
                inner.last_checked_at = Some(time_utils::now_ms());
                tracing::warn!(%error, reason, "update check failed");
            }
        }
        Ok(())
    }

    async fn trigger_download(&'static self, state: AppState) -> Result<(), String> {
        let translator = Translator::from_state(&state).await;
        if self.inner_guard().latest_manifest.is_none() {
            let _ = self
                .check_now_localized(state.clone(), "download-bootstrap")
                .await;
        }
        let (manifest, target_package, target_path) = {
            let mut inner = self.inner_guard();
            if inner.download_in_progress
                || inner.install_in_progress
                || matches!(
                    inner.download.status.as_str(),
                    "downloading" | "verifying" | "installing"
                )
            {
                return Ok(());
            }
            let manifest = inner
                .latest_manifest
                .clone()
                .ok_or_else(|| update_manager_text(&translator, "noUpdateInfo"))?;
            if !inner.update_enabled {
                return Err(update_manager_text(&translator, "featureDisabled"));
            }
            if !inner.has_update {
                return Err(update_manager_text(&translator, "alreadyLatest"));
            }
            let target_package = self.resolve_manifest_package(&manifest, &translator)?;
            let target_path =
                self.build_package_path(&manifest.version, target_package.architecture);
            if inner.download.status == "downloaded"
                && inner.downloaded_path.as_ref() == Some(&target_path)
                && inner.downloaded_sha256.as_deref() == Some(target_package.sha256.as_str())
                && target_path.exists()
            {
                return Ok(());
            }
            inner.download_in_progress = true;
            inner.download = DownloadState {
                status: "downloading".to_string(),
                percent: 0,
                downloaded_bytes: 0,
                total_bytes: None,
                error: None,
                target_version: Some(manifest.version.clone()),
            };
            (manifest, target_package, target_path)
        };
        state.spawn_background("update-download", async move {
            if let Err(error) = self
                .download_internal(translator, manifest, target_package, target_path)
                .await
            {
                self.set_download_error(&error);
                tracing::warn!(%error, "update download failed");
            }
            self.inner_guard().download_in_progress = false;
        });
        Ok(())
    }

    async fn trigger_install(&self, state: &AppState) -> Result<(), String> {
        let Some(_reservation) = self.reserve_install() else {
            return Ok(());
        };
        let translator = Translator::from_state(state).await;
        let (manifest, target_package, downloaded_path) = {
            let inner = self.inner_guard();
            let manifest = inner
                .latest_manifest
                .clone()
                .ok_or_else(|| update_manager_text(&translator, "noInstallableUpdate"))?;
            if !inner.update_enabled || !inner.has_update {
                return Err(update_manager_text(&translator, "noInstallableUpdate"));
            }
            let downloaded_path = inner
                .downloaded_path
                .clone()
                .filter(|_| inner.download.status == "downloaded")
                .ok_or_else(|| update_manager_text(&translator, "downloadPackageFirst"))?;
            let target_package = self.resolve_manifest_package(&manifest, &translator)?;
            (manifest, target_package, downloaded_path)
        };
        if !downloaded_path.exists() {
            self.reset_download_state();
            return Err(update_manager_text(&translator, "packageMissing"));
        }
        let current_sha = compute_file_sha256(&downloaded_path)
            .map_err(|error| error.to_string())?
            .to_ascii_lowercase();
        if current_sha != target_package.sha256.to_ascii_lowercase() {
            self.reset_download_state();
            return Err(update_manager_text(&translator, "packageChecksumFailed"));
        }
        let install_env = build_install_env_content(state.tunnel.cloudflare_ingress_port);
        check_fpk_install_wizard(&downloaded_path, &install_env).await?;
        let backup_path = pre_update_backup_path(&state.settings.sqlite_path);
        if let Err(error) = state
            .storage
            .store
            .prepare_for_system_update(&backup_path)
            .await
        {
            let message = update_manager_text_params(
                &translator,
                "databasePreflightFailed",
                &[("detail", error.to_string())],
            );
            self.set_download_error(&message);
            return Err(message);
        }
        let pending = json!({
            "targetVersion": manifest.version,
            "requestedAt": time_utils::now_iso()
        });
        if let Err(error) = state
            .storage
            .store
            .set_json_value_ex(UPDATE_PENDING_KEY, &pending, UPDATE_PENDING_TTL_SECONDS)
            .await
        {
            self.restore_normal_sync_after_failed_install(state).await;
            let message = error.to_string();
            self.set_download_error(&message);
            return Err(message);
        }
        {
            let mut inner = self.inner_guard();
            inner.download.status = "installing".to_string();
            inner.download.error = None;
        }
        let result = self.write_and_launch_install_script(
            &downloaded_path,
            &target_package.sha256,
            &manifest.version,
            &install_env,
            &translator,
        );
        if let Err(message) = &result {
            self.set_download_error(message);
            let _ = state
                .storage
                .store
                .delete_keys(&[UPDATE_PENDING_KEY.to_string()])
                .await;
            self.restore_normal_sync_after_failed_install(state).await;
        }
        result
    }

    fn reserve_install(&self) -> Option<InstallReservation<'_>> {
        let mut inner = self.inner_guard();
        if inner.install_in_progress || inner.download.status == "installing" {
            return None;
        }
        inner.install_in_progress = true;
        drop(inner);
        Some(InstallReservation { manager: self })
    }

    async fn restore_normal_sync_after_failed_install(&self, state: &AppState) {
        if let Err(error) = state.storage.store.cancel_system_update().await {
            tracing::warn!(%error, "failed to restore SQLite sync mode after cancelled update");
        }
    }

    async fn consume_confirm_message(&self, state: &AppState) -> anyhow::Result<Option<Value>> {
        self.ensure_confirm_by_pending(state).await?;
        Ok(state
            .storage
            .store
            .consume_json_value(UPDATE_CONFIRM_KEY)
            .await?
            .filter(is_valid_confirm_payload))
    }

    async fn ensure_confirm_by_pending(&self, state: &AppState) -> anyhow::Result<()> {
        {
            let inner = self.inner_guard();
            if inner.confirmed_pending_on_boot {
                return Ok(());
            }
        }
        let pending = state
            .storage
            .store
            .get_json_value(UPDATE_PENDING_KEY)
            .await?;
        if let Some(pending) = pending
            && let Some(target_version) = pending_confirmed_target_version(&pending)
        {
            let confirm = json!({
                "version": target_version,
                "completedAt": time_utils::now_iso()
            });
            state
                .storage
                .store
                .set_json_value_ex(UPDATE_CONFIRM_KEY, &confirm, UPDATE_CONFIRM_TTL_SECONDS)
                .await?;
            state
                .storage
                .store
                .delete_keys(&[UPDATE_PENDING_KEY.to_string()])
                .await?;
        }
        self.inner_guard().confirmed_pending_on_boot = true;
        Ok(())
    }

    async fn fetch_manifest(&self) -> Result<OtaManifest, UpdateCheckError> {
        let client =
            update_http_client(UPDATE_CHECK_TIMEOUT_MS).map_err(UpdateCheckError::Message)?;
        #[cfg(not(test))]
        let request = client.get(OTA_LATEST_URL);
        #[cfg(test)]
        let request = client.get(self.test_manifest_url.as_deref().unwrap_or(OTA_LATEST_URL));
        let response = request
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| UpdateCheckError::Message(error.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(UpdateCheckError::HttpStatus(status.as_u16()));
        }
        let payload = crate::http_body::read_response_json_limited::<Value>(
            response,
            MAX_UPDATE_MANIFEST_RESPONSE_BYTES,
        )
        .await
        .unwrap_or(Value::Null);
        if cfg!(windows) {
            parse_windows_manifest_raw(&payload).map_err(UpdateCheckError::Manifest)
        } else {
            parse_manifest_raw(&payload).map_err(UpdateCheckError::Manifest)
        }
    }

    async fn download_internal(
        &'static self,
        translator: Translator,
        manifest: OtaManifest,
        target_package: ResolvedPackage,
        target_path: PathBuf,
    ) -> Result<(), String> {
        self.ensure_dirs();
        let temp_path = target_path.with_extension("fpk.tmp");
        if temp_path.exists() {
            let _ = fs::remove_file(&temp_path);
        }
        let result = async {
            let client = update_http_client(UPDATE_DOWNLOAD_TIMEOUT_MS)?;
            let mut file = fs::File::create(&temp_path).map_err(|error| error.to_string())?;
            let mut response = client
                .get(&target_package.download_url)
                .send()
                .await
                .map_err(|error| error.to_string())?;
            if !response.status().is_success() {
                return Err(update_manager_text_params(
                    &translator,
                    "downloadHttpFailed",
                    &[("status", response.status().as_u16().to_string())],
                ));
            }
            let total = response
                .content_length()
                .filter(|value| *value > 0)
                .map(|value| value as i64);
            let mut loaded = 0i64;
            while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
                file.write_all(&chunk).map_err(|error| error.to_string())?;
                loaded += chunk.len() as i64;
                let percent = download_percent(loaded, total);
                let mut inner = self.inner_guard();
                inner.download = DownloadState {
                    status: "downloading".to_string(),
                    percent,
                    downloaded_bytes: loaded,
                    total_bytes: total,
                    error: None,
                    target_version: Some(manifest.version.clone()),
                };
            }
            file.flush().map_err(|error| error.to_string())?;
            {
                let mut inner = self.inner_guard();
                inner.download.status = "verifying".to_string();
                inner.download.percent = 100;
            }
            let sha256 = compute_file_sha256(&temp_path)
                .map_err(|error| error.to_string())?
                .to_ascii_lowercase();
            if sha256 != target_package.sha256.to_ascii_lowercase() {
                return Err(update_manager_text_params(
                    &translator,
                    "checksumFailed",
                    &[
                        ("expected", target_package.sha256.clone()),
                        ("actual", sha256),
                    ],
                ));
            }
            fs::rename(&temp_path, &target_path).map_err(|error| error.to_string())?;
            let size = fs::metadata(&target_path)
                .map(|metadata| metadata.len() as i64)
                .unwrap_or(loaded);
            let mut inner = self.inner_guard();
            inner.downloaded_path = Some(target_path);
            inner.downloaded_sha256 = Some(sha256);
            inner.download = DownloadState {
                status: "downloaded".to_string(),
                percent: 100,
                downloaded_bytes: size,
                total_bytes: Some(size),
                error: None,
                target_version: Some(manifest.version),
            };
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    fn build_package_path(&self, version: &str, architecture: &str) -> PathBuf {
        self.package_download_dir
            .join(format!("fn-knock-{version}-{architecture}.fpk"))
    }

    fn resolve_manifest_package(
        &self,
        manifest: &OtaManifest,
        translator: &Translator,
    ) -> Result<ResolvedPackage, String> {
        let architecture = detect_architecture(translator)?;
        if architecture == "arm64" {
            if manifest.download_url_arm64.trim().is_empty() {
                return Err(update_manager_text(
                    translator,
                    "manifestMissingArm64DownloadUrl",
                ));
            }
            if manifest.sha256_arm64.trim().is_empty() {
                return Err(update_manager_text(
                    translator,
                    "manifestMissingArm64Checksum",
                ));
            }
            return Ok(ResolvedPackage {
                architecture,
                download_url: manifest.download_url_arm64.clone(),
                sha256: manifest.sha256_arm64.clone(),
            });
        }
        Ok(ResolvedPackage {
            architecture,
            download_url: manifest.download_url.clone(),
            sha256: manifest.sha256.clone(),
        })
    }

    fn reset_download_state(&self) {
        let mut inner = self.inner_guard();
        inner.download = DownloadState::default();
        inner.downloaded_path = None;
        inner.downloaded_sha256 = None;
    }

    fn set_download_error(&self, message: &str) {
        let mut inner = self.inner_guard();
        inner.download.status = "error".to_string();
        inner.download.error = Some(message.to_string());
    }

    fn write_and_launch_install_script(
        &self,
        downloaded_path: &Path,
        expected_sha256: &str,
        expected_version: &str,
        install_env: &str,
        translator: &Translator,
    ) -> Result<(), String> {
        self.ensure_dirs();
        let script_path = self.updates_dir.join("apply-update.sh");
        fs::write(&self.install_env_path, install_env).map_err(|error| error.to_string())?;
        let quoted_path = shell_quote_path(downloaded_path);
        let quoted_env_path = shell_quote_path(&self.install_env_path);
        let script = build_install_script(
            &quoted_path,
            &quoted_env_path,
            expected_sha256,
            expected_version,
        );
        fs::write(&script_path, script).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
                .map_err(|error| error.to_string())?;
        }
        let quoted_script_path = shell_quote_path(&script_path);
        let quoted_log_path = shell_quote_path(&self.install_log_path);
        let launcher = format!(
            r#"if command -v setsid >/dev/null 2>&1; then
  nohup setsid /bin/sh {quoted_script_path} > {quoted_log_path} 2>&1 < /dev/null &
else
  nohup /bin/sh {quoted_script_path} > {quoted_log_path} 2>&1 < /dev/null &
fi"#
        );
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(launcher)
            .status()
            .map_err(|error| error.to_string())?;
        if status.success() {
            Ok(())
        } else {
            let message = update_manager_text(translator, "installStartFailed");
            self.set_download_error(&message);
            Err(message)
        }
    }
}

fn build_install_script(
    quoted_package_path: &str,
    quoted_env_path: &str,
    expected_sha256: &str,
    expected_version: &str,
) -> String {
    let quoted_sha256 = shell_quote_path(Path::new(&expected_sha256.to_ascii_lowercase()));
    let quoted_version = shell_quote_path(Path::new(expected_version));
    format!(
        r#"#!/bin/sh
set -eu
sleep 2

if [ "$(id -u)" -ne 0 ]; then
  if command -v sudo >/dev/null 2>&1; then
    exec sudo -n /bin/sh "$0" "$@"
  fi
  echo "root privileges are required for update installation" >&2
  exit 1
fi

# Keep a byte-for-byte copy outside the app's data directory throughout the
# uninstall and install. Verify the copy before touching the installed app.
stage_dir="$(mktemp -d /tmp/fn-knock-update.XXXXXXXX)"
restart_on_failure=0
cleanup_update() {{
  status="$?"
  trap - EXIT
  rm -rf -- "$stage_dir"
  if [ "$status" -ne 0 ] && [ "$restart_on_failure" -eq 1 ] && [ -f /var/apps/fn-knock/manifest ]; then
    appcenter-cli start fn-knock >/dev/null 2>&1 || true
  fi
  exit "$status"
}}
trap cleanup_update EXIT
package="$stage_dir/fn-knock.fpk"
install_env="$stage_dir/install.env"
cp -- {quoted_package_path} "$package"
actual_sha256="$(sha256sum "$package")"
if [ "${{actual_sha256%% *}}" != {quoted_sha256} ]; then
  echo "The staged FPK checksum does not match the update manifest." >&2
  exit 1
fi
cp -- {quoted_env_path} "$install_env"

resolve_install_volume() {{
  volume=""
  for dir in /vol[1-9]*; do
    [ -d "$dir/@appcenter" ] || continue
    candidate="$(basename "$dir" | sed 's/^vol//')"
    case "$candidate" in
      ''|*[!0-9]*)
        continue
        ;;
    esac
    volume="$candidate"
    break
  done
  echo "$volume"
}}

stage_lifecycle_entrypoint() {{
  lifecycle_main="/var/apps/fn-knock/cmd/main"
  [ -f "$lifecycle_main" ] || return 0
  lifecycle_next="${{lifecycle_main}}.update-next"
  rm -f "$lifecycle_next"
  if ! tar -xOzf "$package" cmd/main > "$lifecycle_next"; then
    rm -f "$lifecycle_next"
    return 1
  fi
  if ! chmod 0755 "$lifecycle_next" || ! /bin/bash -n "$lifecycle_next"; then
    rm -f "$lifecycle_next"
    return 1
  fi
  mv -f "$lifecycle_next" "$lifecycle_main"
  echo "Staged the updated lifecycle entrypoint before stopping the installed app"
}}

start_installed_application() {{
  attempt=1
  max_attempts=10
  while [ "$attempt" -le "$max_attempts" ]; do
    status="$(appcenter-cli status fn-knock 2>/dev/null | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]' || true)"
    case "$status" in
      running)
        return 0
        ;;
      starting)
        ;;
      *)
        appcenter-cli start fn-knock || true
        ;;
    esac
    echo "Waiting for App Center before start retry $attempt/$max_attempts"
    sleep 2
    attempt=$((attempt + 1))
  done
  return 1
}}

install_volume="$(resolve_install_volume)"
stage_lifecycle_entrypoint
restart_on_failure=1
appcenter-cli stop fn-knock
appcenter-cli uninstall fn-knock
if [ -f /var/apps/fn-knock/manifest ]; then
  echo "App Center did not uninstall the old fn-knock package." >&2
  exit 1
fi
mkdir -p /tmp/appcenter
if [ -n "$install_volume" ]; then
  echo "Using appcenter volume: $install_volume"
  appcenter-cli install-fpk "$package" --env "$install_env" --volume "$install_volume"
else
  appcenter-cli install-fpk "$package" --env "$install_env"
fi
# Some App Center versions print an installation error but exit successfully.
if [ ! -f /var/apps/fn-knock/manifest ] ||
   [ "$(sed -n 's/^version[[:space:]]*=[[:space:]]*\([^[:space:]]*\)[[:space:]]*$/\1/p' /var/apps/fn-knock/manifest)" != {quoted_version} ]; then
  echo "App Center did not install the requested fn-knock version. See the install-fpk result above." >&2
  exit 1
fi
start_installed_application
"#
    )
}

fn manager(state: &AppState) -> &'static UpdateManager {
    UPDATE_MANAGER.get_or_init(|| UpdateManager::new(&state.settings.data_dir))
}

fn pre_update_backup_path(sqlite_path: &Path) -> PathBuf {
    let file_name = sqlite_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("fn-knock.sqlite3");
    sqlite_path.with_file_name(format!("{file_name}.pre-update.bak"))
}

fn update_http_client(timeout_ms: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .build()
        .map_err(|error| error.to_string())
}

fn pending_confirmed_target_version(pending: &Value) -> Option<String> {
    let target_version = pending.get("targetVersion").and_then(Value::as_str)?.trim();
    if target_version.is_empty() {
        return None;
    }
    (compare_version(target_version, APP_LOCAL_VERSION) == 0).then(|| target_version.to_string())
}

fn is_valid_confirm_payload(payload: &Value) -> bool {
    payload
        .get("version")
        .and_then(Value::as_str)
        .is_some_and(|version| !version.trim().is_empty())
}

#[cfg(test)]
fn parse_manifest(value: &Value, translator: &Translator) -> Result<OtaManifest, String> {
    parse_manifest_raw(value).map_err(|error| error.localized(translator))
}

fn parse_manifest_raw(value: &Value) -> Result<OtaManifest, ManifestError> {
    let Some(object) = value.as_object() else {
        return Err(ManifestError::FormatInvalid);
    };

    let version = manifest_string(object, "version");
    let update_available = object.get("update_available").and_then(Value::as_bool);
    let force_update = object.get("force_update").and_then(Value::as_bool);
    let download_url = manifest_string(object, "download_url");
    let sha256 = ensure_sha256_raw(&manifest_string(object, "sha256"), "sha256")?;
    let download_url_arm64 = manifest_string(object, "download_url_arm64");
    let sha256_arm64_raw = manifest_string(object, "sha256_arm64");
    let release_notes = manifest_raw_string(object, "release_notes");

    if version.is_empty() {
        return Err(ManifestError::MissingVersion);
    }
    validate_manifest_version(&version)?;
    let update_available = update_available.ok_or(ManifestError::MissingUpdateAvailable)?;
    let force_update = force_update.ok_or(ManifestError::MissingForceUpdate)?;
    if download_url.is_empty() {
        return Err(ManifestError::MissingDownloadUrl);
    }
    if download_url_arm64.is_empty() != sha256_arm64_raw.is_empty() {
        return Err(ManifestError::Arm64FieldsIncomplete);
    }
    let sha256_arm64 = if sha256_arm64_raw.is_empty() {
        String::new()
    } else {
        ensure_sha256_raw(&sha256_arm64_raw, "sha256_arm64")?
    };

    Ok(OtaManifest {
        version,
        update_available,
        force_update,
        download_url,
        sha256,
        download_url_arm64,
        sha256_arm64,
        release_notes,
    })
}

fn parse_windows_manifest_raw(value: &Value) -> Result<OtaManifest, ManifestError> {
    let object = value.as_object().ok_or(ManifestError::FormatInvalid)?;
    let version = manifest_string(object, "version");
    if version.is_empty() {
        return Err(ManifestError::MissingVersion);
    }
    validate_manifest_version(&version)?;
    let update_available = object
        .get("update_available")
        .and_then(Value::as_bool)
        .ok_or(ManifestError::MissingUpdateAvailable)?;
    let force_update = object
        .get("force_update")
        .and_then(Value::as_bool)
        .ok_or(ManifestError::MissingForceUpdate)?;
    let package = object
        .get("packages")
        .and_then(Value::as_object)
        .and_then(|packages| packages.get("windows"))
        .and_then(Value::as_object)
        .and_then(|windows| windows.get("x86_64"))
        .and_then(Value::as_object)
        .ok_or(ManifestError::MissingDownloadUrl)?;
    let download_url = manifest_string(package, "download_url");
    if download_url.is_empty() {
        return Err(ManifestError::MissingDownloadUrl);
    }
    let sha256 = ensure_sha256_raw(&manifest_string(package, "sha256"), "sha256")?;
    Ok(OtaManifest {
        update_available,
        version,
        force_update,
        download_url,
        sha256,
        download_url_arm64: String::new(),
        sha256_arm64: String::new(),
        release_notes: package
            .get("release_notes")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| manifest_raw_string(object, "release_notes")),
    })
}

fn manifest_string(object: &serde_json::Map<String, Value>, key: &str) -> String {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .map(ToString::to_string)
        .unwrap_or_default()
}

fn manifest_raw_string(object: &serde_json::Map<String, Value>, key: &str) -> String {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_default()
}

#[cfg(test)]
fn ensure_sha256(value: &str, field: &str, translator: &Translator) -> Result<String, String> {
    ensure_sha256_raw(value, field).map_err(|error| error.localized(translator))
}

fn ensure_sha256_raw(value: &str, field: &str) -> Result<String, ManifestError> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.len() == 64 && normalized.chars().all(|ch| ch.is_ascii_hexdigit()) {
        Ok(normalized)
    } else {
        Err(ManifestError::FieldInvalid(field.to_string()))
    }
}

fn validate_manifest_version(version: &str) -> Result<(), ManifestError> {
    let valid = version.len() <= 128
        && version
            .chars()
            .any(|character| character.is_ascii_alphanumeric())
        && version.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '+')
        });
    if valid {
        Ok(())
    } else {
        Err(ManifestError::FieldInvalid("version".to_string()))
    }
}

fn detect_architecture(translator: &Translator) -> Result<&'static str, String> {
    match std::env::consts::ARCH {
        "x86_64" | "amd64" => Ok("amd64"),
        "aarch64" | "arm64" => Ok("arm64"),
        other => Err(update_manager_text_params(
            translator,
            "architectureUnsupported",
            &[("arch", other.to_string())],
        )),
    }
}

fn compute_file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn download_percent(loaded: i64, total: Option<i64>) -> i64 {
    total
        .filter(|value| *value > 0)
        .map(|value| (((loaded as f64 / value as f64) * 100.0).round() as i64).clamp(0, 100))
        .unwrap_or(0)
}

async fn check_fpk_install_wizard(package: &Path, install_env: &str) -> Result<(), String> {
    let read_error = |error| format!("无法读取 FPK 安装向导：{error}");
    let wizard = tokio::process::Command::new("tar")
        .arg("-xOzf")
        .arg(package)
        .arg("wizard/install")
        .output()
        .await
        .map_err(read_error)?;
    if wizard.status.success() {
        return validate_install_wizard_env(&wizard.stdout, install_env);
    }
    // fnOS also permits packages without an install wizard.
    let listing = tokio::process::Command::new("tar")
        .arg("-tzf")
        .arg(package)
        .output()
        .await
        .map_err(read_error)?;
    if listing.status.success()
        && !String::from_utf8_lossy(&listing.stdout)
            .lines()
            .any(|entry| entry.trim_start_matches("./") == "wizard/install")
    {
        return Ok(());
    }
    Err("无法读取 FPK 安装向导，请重新下载更新包。".to_string())
}

fn validate_install_wizard_env(wizard: &[u8], install_env: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Step {
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        field: Option<String>,
        #[serde(default)]
        rules: Vec<Rule>,
    }
    #[derive(Deserialize)]
    struct Rule {
        #[serde(default)]
        required: bool,
    }

    let steps: Vec<Step> =
        serde_json::from_slice(wizard).map_err(|error| format!("FPK 安装向导格式有误：{error}"))?;
    for item in steps.into_iter().flat_map(|step| step.items) {
        if let Some(field) = item.field
            && item.rules.iter().any(|rule| rule.required)
            && !install_env
                .lines()
                .filter_map(|line| line.split_once('='))
                .any(|(name, value)| name == field && !value.is_empty())
        {
            return Err(format!(
                "更新包需要安装向导字段 {field}，请通过 fnOS 应用中心手动升级。"
            ));
        }
    }
    Ok(())
}

fn build_install_env_content(cloudflare_ingress_port: u16) -> String {
    let backend_port = resolve_install_port(&["wizard_backend_port", "BACKEND_PORT"], "7998");
    let auth_port = resolve_install_port(&["wizard_auth_port", "AUTH_PORT"], "7997");
    let go_backend_port =
        resolve_install_port(&["wizard_go_backend_port", "GO_BACKEND_PORT"], "7996");
    let go_reproxy_port = resolve_install_port(
        &[
            "wizard_go_reproxy_port",
            "GO_REPROXY_PORT",
            "TRIM_SERVICE_PORT",
        ],
        "7999",
    );
    [
        format!("wizard_backend_port={backend_port}"),
        format!("wizard_auth_port={auth_port}"),
        format!("wizard_go_backend_port={go_backend_port}"),
        format!("wizard_go_reproxy_port={go_reproxy_port}"),
        format!("wizard_cloudflare_ingress_port={cloudflare_ingress_port}"),
        format!("BACKEND_PORT={backend_port}"),
        format!("AUTH_PORT={auth_port}"),
        format!("GO_BACKEND_PORT={go_backend_port}"),
        format!("GO_REPROXY_PORT={go_reproxy_port}"),
        String::new(),
    ]
    .join("\n")
}

fn resolve_install_port(keys: &[&str], fallback: &str) -> String {
    for key in keys {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if let Some(port) = parse_node_decimal_port(trimmed) {
                return port.to_string();
            }
        }
    }
    fallback.to_string()
}

fn parse_node_decimal_port(value: &str) -> Option<u16> {
    let trimmed = value.trim_start();
    let (negative, rest) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let digits = rest
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>();
    if digits.is_empty() {
        return None;
    }
    let parsed = digits.parse::<i64>().ok()?;
    let signed = if negative { -parsed } else { parsed };
    (1..=65_535).contains(&signed).then_some(signed as u16)
}

fn shell_quote_path(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\"'\"'"))
}

fn self_update_available(state: &AppState) -> bool {
    runtime_profile::self_update_available(state)
}

fn self_update_unavailable_message(state: &AppState, translator: &Translator) -> String {
    let profile = runtime_profile::get_runtime_profile(state);
    runtime_profile::capability_unavailable_message("self_update_available", &profile, translator)
}

fn update_check_interval() -> Duration {
    let cron = std::env::var("UPDATE_CRON").ok();
    let interval_seconds = std::env::var("UPDATE_INTERVAL_SECONDS").ok();
    update_check_interval_from_values(cron.as_deref(), interval_seconds.as_deref())
}

fn update_check_interval_from_values(
    cron: Option<&str>,
    interval_seconds: Option<&str>,
) -> Duration {
    let seconds = cron
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            crate::settings::parse_cron_interval_seconds(value, DEFAULT_UPDATE_INTERVAL_SECONDS)
        })
        .or_else(|| {
            interval_seconds
                .and_then(crate::node_compat::parse_i64_prefix_trim_start)
                .and_then(|value| u64::try_from(value).ok())
                .filter(|value| *value > 0)
        })
        .unwrap_or_else(|| {
            crate::settings::parse_cron_interval_seconds(
                DEFAULT_UPDATE_CRON,
                DEFAULT_UPDATE_INTERVAL_SECONDS,
            )
        })
        .max(60);
    Duration::from_secs(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn fpk_lite_update_test_state(data_dir: &Path) -> AppState {
        let mut settings = crate::settings::Settings::from_env();
        settings.runtime_target = "fpk-lite".to_string();
        settings.data_dir = data_dir.join("data");
        settings.gateway_config_dir = data_dir.join("gateway");
        settings.sqlite_path = data_dir.join("fn-knock.sqlite3");
        settings.internal_rpc_token = "fpk-lite-update-test-token".to_string();
        AppState::new(settings)
            .await
            .expect("create FPK Lite state")
    }

    async fn response_json(response: Response) -> Value {
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read response body");
        serde_json::from_slice(&body).expect("parse response body")
    }

    #[test]
    fn compares_versions_like_node() {
        assert_eq!(compare_version("1.8.7", "1.8.6"), 1);
        assert_eq!(compare_version("1.8.6", "1.8.6"), 0);
        assert_eq!(compare_version("1.8.6-beta", "1.8.7"), -1);
        assert_eq!(compare_version("v1.8.8", "1.8.8"), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fpk_lite_can_check_updates_but_cannot_mutate_install_state() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind update manifest fixture");
        let address = listener.local_addr().expect("fixture address");
        let fixture = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept fixture request");
            let mut request = vec![0_u8; 4096];
            let _ = stream.read(&mut request).await;
            let payload = json!({
                "version": "99.0.0",
                "update_available": true,
                "force_update": false,
                "download_url": "https://cdn.fnknock.cn/files/test.fpk",
                "sha256": "a".repeat(64),
                "download_url_arm64": "https://cdn.fnknock.cn/files/test-arm64.fpk",
                "sha256_arm64": "b".repeat(64),
                "release_notes": "Lite update-check fixture",
                "packages": {
                    "windows": {
                        "x86_64": {
                            "download_url": "https://cdn.fnknock.cn/files/test.exe",
                            "sha256": "c".repeat(64)
                        }
                    }
                }
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write fixture response");
        });

        let directory = tempfile::tempdir().expect("create update test directory");
        let state = fpk_lite_update_test_state(directory.path()).await;
        let manager = UpdateManager::new_with_manifest_url(
            directory.path(),
            format!("http://{address}/latest.json"),
        );

        let check_response = check_with_manager(state.clone(), &manager).await;
        assert_eq!(check_response.status(), StatusCode::OK);
        assert_eq!(
            response_json(check_response).await["data"]["latest"]["release_notes"],
            "Lite update-check fixture"
        );
        fixture.await.expect("update fixture task");

        assert_eq!(
            download(State(state.clone())).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            install(State(state.clone())).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            check_and_download(State(state)).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn parses_windows_package_from_shared_latest_manifest() {
        let manifest = parse_windows_manifest_raw(&json!({
            "version": "2.0.0",
            "update_available": true,
            "force_update": true,
            "release_notes": "core notes",
            "packages": {
                "windows": {
                  "x86_64": {
                    "type": "windows",
                    "download_url": "https://cdn.fnknock.cn/files/99.0.0/windows/x86_64/setup.exe",
                    "sha256": "a".repeat(64),
                    "size": 12345
                  }
                }
            }
        }))
        .unwrap();

        assert!(manifest.update_available);
        assert!(manifest.force_update);
        assert_eq!(manifest.version, "2.0.0");
        assert_eq!(manifest.release_notes, "core notes");
        assert_eq!(manifest.sha256, "a".repeat(64));
    }

    #[test]
    fn update_check_interval_matches_node_cron_defaults() {
        assert_eq!(
            update_check_interval_from_values(None, None).as_secs(),
            2 * 24 * 3600
        );
        assert_eq!(
            update_check_interval_from_values(Some("0 0 */2 * *"), Some("7200")).as_secs(),
            2 * 24 * 3600
        );
        assert_eq!(
            update_check_interval_from_values(Some("0 */6 * * *"), None).as_secs(),
            6 * 3600
        );
        assert_eq!(
            update_check_interval_from_values(None, Some("7200")).as_secs(),
            7200
        );
    }

    #[test]
    fn parses_valid_manifest() {
        let translator = Translator::new("zh-CN");
        let manifest = parse_manifest(
            &json!({
                "version": "1.8.7",
                "update_available": true,
                "force_update": false,
                "download_url": "https://example.com/app.fpk",
                "sha256": "a".repeat(64),
                "download_url_arm64": "",
                "sha256_arm64": "",
                "release_notes": "notes"
            }),
            &translator,
        )
        .unwrap();
        assert_eq!(manifest.version, "1.8.7");
        assert!(manifest.update_available);
    }

    #[test]
    fn manifest_release_notes_preserve_raw_string_like_node() {
        let translator = Translator::new("zh-CN");
        let manifest = parse_manifest(
            &json!({
                "version": "1.8.7",
                "update_available": true,
                "force_update": false,
                "download_url": "https://example.com/app.fpk",
                "sha256": "a".repeat(64),
                "release_notes": "  notes\n "
            }),
            &translator,
        )
        .unwrap();
        assert_eq!(manifest.release_notes, "  notes\n ");
    }

    #[test]
    fn rejects_invalid_manifest_checksum() {
        let translator = Translator::new("zh-CN");
        let error = parse_manifest(
            &json!({
                "version": "1.8.7",
                "update_available": true,
                "force_update": false,
                "download_url": "https://example.com/app.fpk",
                "sha256": "bad"
            }),
            &translator,
        )
        .unwrap_err();
        assert!(error.contains("sha256"));
    }

    #[test]
    fn rejects_invalid_manifest_json_like_node() {
        let translator = Translator::new("zh-CN");
        assert_eq!(
            parse_manifest(&Value::Null, &translator).unwrap_err(),
            update_manager_text(&translator, "manifestFormatInvalid")
        );
    }

    #[test]
    fn manifest_validates_main_checksum_before_required_fields_like_node() {
        let translator = Translator::new("zh-CN");
        assert_eq!(
            parse_manifest(&json!({}), &translator).unwrap_err(),
            update_manager_text_params(
                &translator,
                "manifestFieldInvalid",
                &[("field", "sha256".to_string())]
            )
        );
    }

    #[test]
    fn manifest_reports_arm64_incomplete_before_arm64_checksum_like_node() {
        let translator = Translator::new("zh-CN");
        assert_eq!(
            parse_manifest(
                &json!({
                    "version": "1.8.7",
                    "update_available": true,
                    "force_update": false,
                    "download_url": "https://example.com/app.fpk",
                    "sha256": "a".repeat(64),
                    "sha256_arm64": "bad"
                }),
                &translator
            )
            .unwrap_err(),
            update_manager_text(&translator, "manifestArm64FieldsIncomplete")
        );
    }

    #[test]
    fn manifest_validates_arm64_checksum_when_arm64_url_exists_like_node() {
        let translator = Translator::new("zh-CN");
        let error = parse_manifest(
            &json!({
                "version": "1.8.7",
                "update_available": true,
                "force_update": false,
                "download_url": "https://example.com/app.fpk",
                "sha256": "a".repeat(64),
                "download_url_arm64": "https://example.com/app-arm64.fpk",
                "sha256_arm64": "bad"
            }),
            &translator,
        )
        .unwrap_err();
        assert!(error.contains("sha256_arm64"));
    }

    #[test]
    fn pending_confirmation_uses_node_version_comparison() {
        assert_eq!(
            pending_confirmed_target_version(
                &json!({ "targetVersion": format!(" v{} ", APP_LOCAL_VERSION) })
            ),
            Some(format!("v{}", APP_LOCAL_VERSION))
        );
        assert_eq!(
            pending_confirmed_target_version(&json!({ "targetVersion": "0.0.1" })),
            None
        );
        assert_eq!(
            pending_confirmed_target_version(&json!({ "targetVersion": "   " })),
            None
        );
    }

    #[test]
    fn validates_confirm_payload_like_node() {
        assert!(is_valid_confirm_payload(&json!({
            "version": "1.8.8",
            "completedAt": "2026-07-07T00:00:00.000Z"
        })));
        assert!(!is_valid_confirm_payload(&json!({ "version": "" })));
        assert!(!is_valid_confirm_payload(&json!({ "completedAt": "now" })));
    }

    #[test]
    fn parses_install_ports_like_node_parse_int() {
        assert_eq!(parse_node_decimal_port("7999"), Some(7_999));
        assert_eq!(parse_node_decimal_port("7999abc"), Some(7_999));
        assert_eq!(parse_node_decimal_port("+7999"), Some(7_999));
        assert_eq!(parse_node_decimal_port("0x10"), None);
        assert_eq!(parse_node_decimal_port("0"), None);
        assert_eq!(parse_node_decimal_port("-1"), None);
        assert_eq!(parse_node_decimal_port("65536"), None);
        assert_eq!(parse_node_decimal_port("abc7999"), None);
    }

    #[test]
    fn download_progress_rounds_like_node() {
        assert_eq!(download_percent(1, Some(3)), 33);
        assert_eq!(download_percent(2, Some(3)), 67);
        assert_eq!(download_percent(5, Some(0)), 0);
        assert_eq!(download_percent(5, None), 0);
        assert_eq!(download_percent(120, Some(100)), 100);
    }

    #[test]
    fn localizes_update_route_and_manager_text() {
        let translator = Translator::new("zh-CN");
        assert_eq!(
            update_route_text(&translator, "downloadStarted"),
            "已开始下载更新包"
        );
        assert_eq!(
            parse_manifest(&json!({}), &translator).unwrap_err(),
            "更新信息 sha256 无效"
        );
        assert_eq!(
            ensure_sha256("bad", "sha256", &translator).unwrap_err(),
            "更新信息 sha256 无效"
        );
    }

    #[test]
    fn install_reservation_blocks_duplicate_install_until_released() {
        let directory = tempfile::tempdir().expect("create update directory");
        let manager = UpdateManager::new(directory.path());

        let reservation = manager.reserve_install().expect("reserve install");
        assert!(manager.reserve_install().is_none());
        drop(reservation);
        assert!(manager.reserve_install().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fpk_preflight_reads_the_target_archive_before_install() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("test.fpk");
        let wizard = dir.path().join("wizard");
        fs::create_dir(&wizard).unwrap();
        let pack = || {
            assert!(
                Command::new("tar")
                    .current_dir(dir.path())
                    .args(["-czf", "test.fpk", "wizard"])
                    .status()
                    .unwrap()
                    .success()
            );
        };
        pack();
        check_fpk_install_wizard(&package, "").await.unwrap();
        fs::write(
            wizard.join("install"),
            include_bytes!("../../../fn-knock/wizard/install"),
        )
        .unwrap();
        pack();
        assert!(
            check_fpk_install_wizard(&package, "")
                .await
                .unwrap_err()
                .contains("wizard_backend_port")
        );
        check_fpk_install_wizard(&package, &build_install_env_content(27999))
            .await
            .unwrap();
        fs::write(&package, b"broken archive").unwrap();
        assert!(check_fpk_install_wizard(&package, "").await.is_err());
    }

    #[test]
    fn fpk_wizard_accepts_old_installer_and_preserves_configured_origin() {
        let wizard = include_bytes!("../../../fn-knock/wizard/install");
        let legacy = "wizard_backend_port=7998\nwizard_auth_port=7997\nwizard_go_backend_port=7996\nwizard_go_reproxy_port=7999\n";
        validate_install_wizard_env(wizard, legacy).unwrap();
        let env = build_install_env_content(27999);
        validate_install_wizard_env(wizard, &env).unwrap();
        assert!(
            env.lines()
                .any(|line| line == "wizard_cloudflare_ingress_port=27999")
        );

        // A future required field must block the upgrade before stopping the app.
        let incompatible =
            br#"[{"items":[{"field":"wizard_future_port","rules":[{"required":true}]}]}]"#;
        assert!(
            validate_install_wizard_env(incompatible, &env)
                .unwrap_err()
                .contains("wizard_future_port")
        );
    }

    #[test]
    fn install_script_aborts_when_stop_or_uninstall_fails() {
        let script = build_install_script(
            "'/tmp/update.fpk'",
            "'/tmp/install.env'",
            &"a".repeat(64),
            "2.5.13",
        );
        assert!(script.contains("appcenter-cli stop fn-knock\n"));
        assert!(script.contains("appcenter-cli uninstall fn-knock\n"));
        assert!(!script.contains("appcenter-cli stop fn-knock || true"));
        assert!(!script.contains("appcenter-cli uninstall fn-knock || true"));
        assert!(script.contains("trap cleanup_update EXIT"));
        assert!(script.contains("appcenter-cli start fn-knock >/dev/null 2>&1 || true"));
        assert!(script.contains("tar -xOzf \"$package\" cmd/main"));
        assert!(script.contains("/bin/bash -n \"$lifecycle_next\""));
        assert!(script.contains("rm -f \"$lifecycle_next\""));
        assert!(script.contains("start_installed_application"));
        assert!(script.contains("max_attempts=10"));
        assert!(script.contains("tr -d '[:space:]'"));
        assert!(script.contains("      running)"));
        assert!(!script.contains("*running*)"));

        let stage = script.find("stage_lifecycle_entrypoint\n").unwrap();
        let stop = script.find("appcenter-cli stop fn-knock").unwrap();
        let uninstall = script.find("appcenter-cli uninstall fn-knock").unwrap();
        let install = script.find("appcenter-cli install-fpk").unwrap();
        assert!(stage < stop && stop < uninstall && uninstall < install);

        #[cfg(unix)]
        {
            let mut child = std::process::Command::new("/bin/sh")
                .arg("-n")
                .stdin(std::process::Stdio::piped())
                .spawn()
                .expect("start shell syntax check");
            std::io::Write::write_all(
                child.stdin.as_mut().expect("shell stdin"),
                script.as_bytes(),
            )
            .expect("write install script");
            assert!(child.wait().expect("wait for shell syntax check").success());
        }
    }

    #[cfg(unix)]
    #[test]
    fn installer_passes_the_verified_fpk_unchanged_after_uninstall() {
        use std::os::unix::fs::PermissionsExt;

        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path();
        let installed = root.join("installed");
        let bin = root.join("bin");
        let downloaded = root.join("download.fpk");
        let trusted = root.join("trusted.fpk");
        let env_file = root.join("install.env");
        let version = "2.5.12";
        fs::create_dir_all(installed.join("cmd")).unwrap();
        fs::write(installed.join("cmd/main"), "#!/bin/bash\nexit 0\n").unwrap();
        fs::write(installed.join("manifest"), "version=2.5.11\n").unwrap();
        fs::write(&env_file, "wizard_backend_port=7998\n").unwrap();
        fs::create_dir(&bin).unwrap();
        if let Some(package) = std::env::var_os("FN_KNOCK_TEST_SIGNED_FPK") {
            fs::copy(package, &downloaded).unwrap();
        } else {
            fs::create_dir(root.join("META-INF")).unwrap();
            fs::write(root.join("META-INF/signature.json"), "{}").unwrap();
            assert!(
                Command::new("tar")
                    .current_dir(root)
                    .args(["-czf", "download.fpk", "-C"])
                    .arg(&installed)
                    .args(["cmd", "-C"])
                    .arg(root)
                    .arg("META-INF")
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fs::copy(&downloaded, &trusted).unwrap();
        let sha256 = compute_file_sha256(&trusted).unwrap();
        for (name, script) in [
            ("id", "#!/bin/sh\necho 0\n"),
            ("sleep", "#!/bin/sh\nexit 0\n"),
            (
                "appcenter-cli",
                r#"#!/bin/sh
set -eu
printf '%s\n' "$1" >> "$SANDBOX/calls"
case "$1" in
  stop) ;;
  uninstall) rm "$SANDBOX/installed/manifest" "$SANDBOX/download.fpk" "$SANDBOX/install.env" ;;
  install-fpk)
    cmp "$2" "$SANDBOX/trusted.fpk"
    test "$3" = --env
    grep -qx wizard_backend_port=7998 "$4"
    printf '%s\n' "$2" > "$SANDBOX/staged-path"
    printf 'version      = 2.5.12\n' > "$SANDBOX/installed/manifest"
    ;;
  status) echo running ;;
  *) exit 1 ;;
esac
"#,
            ),
        ] {
            let executable = bin.join(name);
            fs::write(&executable, script).unwrap();
            fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        let run = |expected_sha256: &str| {
            let script = build_install_script(
                &shell_quote_path(&downloaded),
                &shell_quote_path(&env_file),
                expected_sha256,
                version,
            )
            .replace("/var/apps/fn-knock", installed.to_str().unwrap())
            .replace("/vol[1-9]*", root.join("vol[1-9]*").to_str().unwrap())
            .replace("/tmp/appcenter", root.join("appcenter").to_str().unwrap());
            Command::new("/bin/sh")
                .args(["-c", &script])
                .env("SANDBOX", root)
                .env("PATH", &path)
                .output()
                .unwrap()
        };

        let invalid = run(&"0".repeat(64));
        assert!(!invalid.status.success());
        assert!(String::from_utf8_lossy(&invalid.stderr).contains("checksum does not match"));
        assert!(!root.join("calls").exists());

        let valid = run(&sha256);
        assert!(
            valid.status.success(),
            "stdout: {}; stderr: {}",
            String::from_utf8_lossy(&valid.stdout),
            String::from_utf8_lossy(&valid.stderr)
        );
        assert_eq!(
            fs::read_to_string(root.join("calls")).unwrap(),
            "stop\nuninstall\ninstall-fpk\nstatus\n"
        );
        assert!(!downloaded.exists());
        let staged_path = fs::read_to_string(root.join("staged-path")).unwrap();
        assert!(!Path::new(staged_path.trim()).exists());
    }

    #[test]
    fn shell_paths_are_single_quoted_without_expansion_gaps() {
        let quoted = shell_quote_path(Path::new("/tmp/a'$(touch injected).fpk"));
        assert_eq!(quoted, "'/tmp/a'\"'\"'$(touch injected).fpk'");
        let script = build_install_script(&quoted, "'/tmp/install.env'", &"a".repeat(64), "2.5.13");
        assert!(script.contains(&format!("cp -- {quoted} \"$package\"")));
    }

    #[test]
    fn manifest_rejects_unsafe_version_file_components() {
        let translator = Translator::new("zh-CN");
        let error = parse_manifest(
            &json!({
                "version": "2.0.0/../../$(touch injected)",
                "update_available": true,
                "force_update": false,
                "download_url": "https://example.com/app.fpk",
                "sha256": "a".repeat(64),
                "release_notes": "notes"
            }),
            &translator,
        )
        .expect_err("unsafe version must be rejected");
        assert_eq!(error, "更新信息 version 无效");
    }
}
