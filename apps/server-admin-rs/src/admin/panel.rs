use crate::auth::password::derive_password_hash;
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Request, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::env;
use subtle::ConstantTimeEq;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    cookies::{self, ADMIN_PANEL_SESSION_COOKIE_NAME, SESSION_COOKIE_NAME},
    crypto_utils, http_utils,
    i18n::Translator,
    proxy_config,
    response::{self, ApiEnvelope},
    runtime_config,
    runtime_profile::{self, RuntimeProfile},
    state::AppState,
    store::{DockerAdminPasswordRecord, DockerAdminSessionRecord},
    system::dashboard::allow_iframe_embedding,
    system_events, time_utils,
};

const DEFAULT_SESSION_TTL_SECONDS: i64 = 12 * 60 * 60;
const MIN_SESSION_TTL_SECONDS: i64 = 15 * 60;
const MAX_SESSION_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;
const REMEMBER_ME_SESSION_TTL_SECONDS: i64 = 30 * 24 * 60 * 60;
const SCRYPT_N: u32 = 16_384;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_KEY_LENGTH: usize = 64;
pub(crate) const ADMIN_AUTH_RESPONSE_HEADER: &str = "x-fn-knock-admin-auth";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PanelSessionBinding {
    Soft,
    Strict,
}

fn admin_panel_text(translator: &Translator, key: &str) -> String {
    translator.t(&format!("server.admin.{key}"))
}

fn admin_panel_text_params(
    translator: &Translator,
    key: &str,
    params: &[(&str, String)],
) -> String {
    translator.t_params(&format!("server.admin.{key}"), params)
}

fn admin_panel_route_text(translator: &Translator, key: &str) -> String {
    translator.t(&format!("server.admin.adminPanelRoutes.{key}"))
}

fn docker_admin_panel_text(translator: &Translator, key: &str) -> String {
    translator.t(&format!("server.dockerAdminPanel.{key}"))
}

#[derive(Clone, Copy)]
struct PanelRuntime {
    enabled: bool,
}

#[derive(Deserialize)]
struct PasswordBody {
    password: String,
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
    #[serde(default, rename = "rememberMe")]
    remember_me: bool,
}

pub fn admin_routes(protected_admin_view: bool) -> Router<AppState> {
    let panel_config_routes: Router<AppState> = panel_config_routes().into();
    let panel_session_routes: Router<AppState> = panel_session_routes().into();
    Router::new()
        .merge(panel_session_routes)
        .merge(panel_config_routes)
        .layer(Extension(PanelRuntime {
            enabled: protected_admin_view,
        }))
}

/// Panel bootstrap and session mutation endpoints share the annotated runtime
/// routes used to generate their OpenAPI operations.
pub(crate) fn panel_session_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(bootstrap))
        .routes(routes!(set_password))
        .routes(routes!(change_password))
        .routes(routes!(login))
        .routes(routes!(logout))
}

/// The locale and appearance endpoints share their annotated route definition
/// with the OpenAPI document. Keep this separate from the panel-auth handlers
/// above so additions cannot silently bypass the API contract.
pub(crate) fn panel_config_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(config))
        .routes(routes!(locale))
        .routes(routes!(update_locale))
        .routes(routes!(appearance))
        .routes(routes!(update_appearance))
}

pub async fn admin_auth_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if is_admin_public_path(path) {
        return next.run(req).await;
    }

    match resolve_panel_auth_context(&state, req.headers()).await {
        Ok(context)
            if context
                .get("authenticated")
                .and_then(Value::as_bool)
                .unwrap_or(false) =>
        {
            let refresh_cookie = panel_session_refresh_cookie(
                &context,
                req.headers(),
                http_utils::is_secure_request(req.headers(), req.uri()),
            );
            let mut response = next.run(req).await;
            append_panel_session_refresh_cookie(&mut response, refresh_cookie);
            response
        }
        Ok(_) => {
            let translator = Translator::from_state(&state).await;
            admin_auth_required_response(response::error(
                StatusCode::UNAUTHORIZED,
                admin_panel_route_text(&translator, "signInRequired"),
            ))
        }
        Err(error) => {
            let translator = Translator::from_state(&state).await;
            tracing::warn!(%error, "failed to resolve admin panel auth context");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "verifySessionFailed"),
            )
        }
    }
}

pub(crate) fn admin_auth_required_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        ADMIN_AUTH_RESPONSE_HEADER,
        HeaderValue::from_static("required"),
    );
    response
}

pub(crate) fn panel_session_refresh_cookie(
    context: &Value,
    headers: &HeaderMap,
    secure: bool,
) -> Option<String> {
    if context.get("auth_source").and_then(Value::as_str) != Some("panel_session") {
        return None;
    }
    let ttl_seconds = context
        .get("session_ttl_seconds")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)?;
    let session_id = cookies::read_cookie(headers, ADMIN_PANEL_SESSION_COOKIE_NAME)?;
    Some(cookies::admin_panel_cookie(
        &session_id,
        ttl_seconds,
        secure,
    ))
}

pub(crate) fn append_panel_session_refresh_cookie(response: &mut Response, cookie: Option<String>) {
    let already_sets_panel_session = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            value
                .trim_start()
                .starts_with(&format!("{ADMIN_PANEL_SESSION_COOKIE_NAME}="))
        });
    if already_sets_panel_session {
        return;
    }
    if let Some(cookie) = cookie
        && let Ok(value) = HeaderValue::from_str(&cookie)
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn is_admin_public_path(path: &str) -> bool {
    matches!(
        path,
        "/api/admin/healthz"
            | "/api/admin/panel/bootstrap"
            | "/api/admin/panel/login"
            | "/api/admin/panel/password"
            | "/api/admin/panel/logout"
    )
}

#[utoipa::path(
    get,
    path = "/api/admin/panel/bootstrap",
    tag = "panel",
    operation_id = "get_api_admin_panel_bootstrap",
    responses((status = 200, description = "Admin panel bootstrap state"))
)]
async fn bootstrap(
    State(state): State<AppState>,
    Extension(runtime): Extension<PanelRuntime>,
    headers: HeaderMap,
) -> Response {
    match build_bootstrap_state(&state, &headers, runtime.enabled).await {
        Ok(data) => response::ok(data).into_response(),
        Err(error) => {
            let translator = Translator::from_state(&state).await;
            tracing::warn!(%error, "failed to build docker admin bootstrap state");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadStateFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/config", tag = "config", operation_id = "get_api_admin_config", responses((status = 200, description = "Safe application configuration")))]
async fn config(State(state): State<AppState>) -> Response {
    match state.storage.store.get_config().await {
        Ok(mut config) => {
            let host_mappings_revision = proxy_config::host_mappings_revision_from_config(&config);
            let host_mapping_catalog_revision =
                proxy_config::host_mapping_catalog_revision_from_config(&config);
            enrich_gateway_logging_config(&state, &mut config).await;
            let protocol_mapping_feature =
                match runtime_config::load_protocol_mapping_feature(&state, Some(&config)).await {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::warn!(%error, "failed to load protocol mapping feature");
                        runtime_config::normalize_protocol_mapping_feature(
                            config.get("protocol_mapping_feature"),
                        )
                    }
                };
            let mut response = response::ok(build_safe_app_config(
                config,
                runtime_profile::get_runtime_profile(&state),
                protocol_mapping_feature,
            ))
            .into_response();
            if let Ok(value) = HeaderValue::from_str(&host_mappings_revision) {
                response.headers_mut().insert(
                    axum::http::HeaderName::from_static(
                        proxy_config::HOST_MAPPINGS_REVISION_HEADER,
                    ),
                    value,
                );
            }
            if let Ok(value) = HeaderValue::from_str(&host_mapping_catalog_revision) {
                response.headers_mut().insert(
                    axum::http::HeaderName::from_static(
                        proxy_config::HOST_MAPPING_CATALOG_REVISION_HEADER,
                    ),
                    value,
                );
            }
            response
        }
        Err(error) => {
            let translator = Translator::from_state(&state).await;
            tracing::warn!(%error, "failed to load config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadConfigFailed"),
            )
        }
    }
}

async fn enrich_gateway_logging_config(state: &AppState, config: &mut Value) {
    let logging_snapshot = config.get("gateway_logging").cloned();
    let current = logging_snapshot.as_ref();
    let custom_logs_dir = current
        .and_then(|v| v.get("custom_logs_dir"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let enabled = current
        .and_then(|value| value.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let record_localhost = current
        .and_then(|value| value.get("record_localhost"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_days = current
        .and_then(|value| value.get("max_days"))
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .unwrap_or(7);
    let runtime = match state.gateway.client.get_logging_config().await {
        Ok(value) if value.get("success").and_then(Value::as_bool) == Some(true) => {
            value.pointer("/data").cloned().unwrap_or(Value::Null)
        }
        Ok(value) => {
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            tracing::warn!(%message, "Go backend rejected gateway logging config request");
            Value::Null
        }
        Err(error) => {
            tracing::warn!(%error, "failed to read gateway logging runtime config");
            Value::Null
        }
    };
    if let Some(object) = config.as_object_mut() {
        object.insert(
            "gateway_logging".to_string(),
            json!({
                "enabled": enabled,
                "record_localhost": record_localhost,
                "max_days": max_days,
                "max_daily_size_mb": current.and_then(|v| v.get("max_daily_size_mb")).and_then(Value::as_i64).unwrap_or(256),
                "max_total_size_mb": current.and_then(|v| v.get("max_total_size_mb")).and_then(Value::as_i64).unwrap_or(1024),
                "today_size_bytes": runtime.get("today_size_bytes").and_then(Value::as_u64).unwrap_or(0),
                "total_size_bytes": runtime.get("total_size_bytes").and_then(Value::as_u64).unwrap_or(0),
                "capacity_dropped_entries": runtime.get("capacity_dropped_entries").and_then(Value::as_u64).unwrap_or(0),
                "cleanup_error": runtime.get("cleanup_error").and_then(Value::as_str).unwrap_or(""),
                "custom_logs_dir": custom_logs_dir,
                "default_logs_dir": runtime.get("default_logs_dir").and_then(Value::as_str).unwrap_or(""),
                "logs_dir": runtime.get("logs_dir").and_then(Value::as_str).unwrap_or(""),
                "dropped_entries": runtime.get("dropped_entries").and_then(Value::as_u64).unwrap_or(0),
                "queue_size": runtime.get("queue_size").and_then(Value::as_i64).unwrap_or(0),
                "queue_depth": runtime.get("queue_depth").and_then(Value::as_i64).unwrap_or(0),
            }),
        );
    }
}

pub(crate) fn build_safe_app_config(
    mut config: Value,
    profile: RuntimeProfile,
    protocol_mapping_feature: Value,
) -> Value {
    crate::store::strip_internal_config_metadata(&mut config);
    if !config.is_object() {
        config = crate::store::default_config();
    }
    let iframe_embedding_allowed = allow_iframe_embedding(config.get("dashboard_display"));
    if let Some(object) = config.as_object_mut() {
        object.remove("terminal_feature");
        if let Some(display) = object
            .get_mut("dashboard_display")
            .and_then(Value::as_object_mut)
        {
            display.insert(
                "allow_iframe_embedding".to_string(),
                Value::Bool(iframe_embedding_allowed),
            );
        }
        if !object
            .get("host_mapping_groups")
            .is_some_and(Value::is_array)
        {
            object.insert("host_mapping_groups".to_string(), json!([]));
        }
        let grouped_view = object
            .get("host_mapping_grouped_view")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        object.insert("host_mapping_grouped_view".to_string(), json!(grouped_view));
        if let Some(mappings) = object
            .get_mut("host_mappings")
            .and_then(Value::as_array_mut)
        {
            proxy_config::normalize_host_mapping_response_defaults(mappings);
        }
    }
    let capabilities = runtime_profile::get_runtime_capabilities(&profile);
    let ssl = safe_ssl_config(config.get("ssl"));
    let fnos_share_bypass =
        runtime_config::normalize_fnos_share_bypass(config.get("fnos_share_bypass"));
    let fnos_port_icon_hijack =
        runtime_config::normalize_fnos_port_icon_hijack(config.get("fnos_port_icon_hijack"));
    let fnos_connect_waf =
        runtime_config::normalize_fnos_connect_waf(config.get("fnos_connect_waf"));
    let fnos_network_tuning =
        runtime_config::normalize_fnos_network_tuning(config.get("fnos_network_tuning"));
    let firewall_additional_ports = runtime_config::normalize_firewall_additional_ports(
        config.get("firewall_additional_ports"),
    );
    let firewall_ranges = runtime_config::configured_firewall_port_ranges(&config);
    let locale = normalize_locale_config(config.get("locale").unwrap_or(&Value::Null));
    let appearance = normalize_appearance_config(config.get("appearance").unwrap_or(&Value::Null));

    if let Some(object) = config.as_object_mut() {
        object.insert(
            "runtime_profile".to_string(),
            serde_json::to_value(profile).unwrap_or(Value::Null),
        );
        object.insert(
            "capabilities".to_string(),
            serde_json::to_value(capabilities).unwrap_or(Value::Null),
        );
        object.insert(
            "protocol_mapping_feature".to_string(),
            protocol_mapping_feature,
        );
        object.insert("ssl".to_string(), ssl);
        object.insert("fnos_share_bypass".to_string(), fnos_share_bypass);
        object.insert("fnos_port_icon_hijack".to_string(), fnos_port_icon_hijack);
        object.insert("fnos_connect_waf".to_string(), fnos_connect_waf);
        object.insert("fnos_network_tuning".to_string(), fnos_network_tuning);
        object.insert(
            "firewall_additional_ports".to_string(),
            json!(firewall_additional_ports),
        );
        object.insert(
            "firewall_additional_port_ranges".to_string(),
            json!(firewall_ranges),
        );
        object.insert("locale".to_string(), locale);
        object.insert("appearance".to_string(), appearance);
    }
    config
}

fn safe_ssl_config(value: Option<&Value>) -> Value {
    let cert_present = value
        .and_then(|value| value.get("cert"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|value| !value.is_empty());
    let key_present = value
        .and_then(|value| value.get("key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|value| !value.is_empty());
    let deployment_mode = value
        .and_then(|value| value.get("deployment_mode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("single_active");
    let certificate_count = value
        .and_then(|value| value.get("certificates"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or_default();
    let mut object = serde_json::Map::new();
    object.insert(
        "enabled".to_string(),
        Value::Bool(cert_present && key_present),
    );
    if let Some(active_cert_id) = value
        .and_then(|value| value.get("active_cert_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        object.insert(
            "active_cert_id".to_string(),
            Value::String(active_cert_id.to_string()),
        );
    }
    object.insert(
        "deployment_mode".to_string(),
        Value::String(deployment_mode.to_string()),
    );
    object.insert("certificate_count".to_string(), json!(certificate_count));
    Value::Object(object)
}

#[utoipa::path(
    get,
    path = "/api/admin/config/locale",
    tag = "config",
    operation_id = "get_api_admin_config_locale",
    responses((status = 200, description = "Locale configuration"))
)]
async fn locale(State(state): State<AppState>) -> Response {
    match state.storage.store.locale().await {
        Ok(locale) => response::ok(locale).into_response(),
        Err(error) => {
            let translator = Translator::from_state(&state).await;
            tracing::warn!(%error, "failed to load locale config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadLocaleFailed"),
            )
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/admin/config/appearance",
    tag = "config",
    operation_id = "get_api_admin_config_appearance",
    responses((status = 200, description = "Appearance configuration"))
)]
async fn appearance(State(state): State<AppState>) -> Response {
    match state.storage.store.appearance().await {
        Ok(appearance) => response::ok(appearance).into_response(),
        Err(error) => {
            let translator = Translator::from_state(&state).await;
            tracing::warn!(%error, "failed to load appearance config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadAppearanceFailed"),
            )
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/config/locale",
    tag = "config",
    operation_id = "post_api_admin_config_locale",
    request_body = serde_json::Value,
    responses((status = 200, description = "Updated locale configuration"))
)]
async fn update_locale(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let translator = Translator::from_state(&state).await;
    let next = normalize_locale_config(&body);
    match save_config_section(&state, "locale", next.clone()).await {
        Ok(()) => {
            state.set_browser_locale(&next).await;
            if let Err(error) = state.gateway.client.set_locale_config(&next).await {
                tracing::warn!(%error, "failed to sync locale config to Go backend");
            }
            response::ok(next).into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "failed to save locale config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "saveLocaleFailed"),
            )
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/config/appearance",
    tag = "config",
    operation_id = "post_api_admin_config_appearance",
    request_body = serde_json::Value,
    responses((status = 200, description = "Updated appearance configuration"))
)]
async fn update_appearance(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let translator = Translator::from_state(&state).await;
    let next = normalize_appearance_config(&body);
    match save_config_section(&state, "appearance", next.clone()).await {
        Ok(()) => response::ok(next).into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to save appearance config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "saveAppearanceFailed"),
            )
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/panel/password",
    tag = "panel",
    operation_id = "post_api_admin_panel_password",
    request_body = serde_json::Value,
    responses((status = 200, description = "Configured admin panel password"))
)]
async fn set_password(
    State(state): State<AppState>,
    Extension(runtime): Extension<PanelRuntime>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<PasswordBody>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    if !runtime.enabled {
        return response::error(
            StatusCode::BAD_REQUEST,
            admin_panel_text(&translator, "dockerPanel.passwordNotNeeded"),
        );
    }

    if let Err(key) = validate_password(&body.password) {
        return response::error(
            StatusCode::BAD_REQUEST,
            docker_admin_panel_text(&translator, key),
        );
    }

    match state.storage.store.docker_admin_password().await {
        Ok(Some(_)) => {
            return response::error(
                StatusCode::BAD_REQUEST,
                docker_admin_panel_text(&translator, "passwordAlreadyConfigured"),
            );
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "failed to load docker admin password record");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadPasswordFailed"),
            );
        }
    }

    let record = match make_password_record(&body.password, None).await {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(%error, "failed to derive docker admin password hash");
            return crate::auth::password::password_hash_error_response(
                &error,
                admin_panel_text(&translator, "dockerPanel.setPasswordFailed"),
            );
        }
    };
    match state
        .storage
        .store
        .install_docker_admin_password_if_absent_and_clear_security_state(&record)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return response::error(
                StatusCode::BAD_REQUEST,
                docker_admin_panel_text(&translator, "passwordAlreadyConfigured"),
            );
        }
        Err(error) => {
            tracing::warn!(%error, "failed to store docker admin password");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_text(&translator, "dockerPanel.setPasswordFailed"),
            );
        }
    }

    let session_ttl_seconds = session_ttl_seconds();
    let password_revision = docker_admin_password_revision(&record);
    let session =
        match create_panel_session(&state, &headers, session_ttl_seconds, &password_revision).await
        {
            Ok(session) => session,
            Err(error) => {
                tracing::warn!(%error, "failed to create docker admin session");
                return response::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    admin_panel_route_text(&translator, "createSessionFailed"),
                );
            }
        };
    let _ = state
        .storage
        .store
        .reset_docker_admin_login_attempt(&client_ip_for_tracking(&headers))
        .await;

    panel_success_with_cookie(
        &state,
        &headers,
        runtime.enabled,
        Some(&session),
        cookies::admin_panel_cookie(
            &session.id,
            session_ttl_seconds,
            http_utils::is_secure_request(&headers, &uri),
        ),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/api/admin/panel/password/change",
    tag = "panel",
    operation_id = "post_api_admin_panel_password_change",
    request_body = serde_json::Value,
    responses((status = 200, description = "Changed admin panel password"))
)]
async fn change_password(
    State(state): State<AppState>,
    Extension(runtime): Extension<PanelRuntime>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<PasswordBody>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    if !runtime.enabled {
        return response::error(
            StatusCode::BAD_REQUEST,
            admin_panel_text(&translator, "dockerPanel.passwordChangeUnsupported"),
        );
    }
    if let Err(key) = validate_password(&body.password) {
        return response::error(
            StatusCode::BAD_REQUEST,
            docker_admin_panel_text(&translator, key),
        );
    }

    let existing = match state.storage.store.docker_admin_password().await {
        Ok(Some(record)) => record,
        Ok(None) => {
            return response::error(
                StatusCode::BAD_REQUEST,
                docker_admin_panel_text(&translator, "passwordNotConfigured"),
            );
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load docker admin password");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadPasswordFailed"),
            );
        }
    };

    match verify_password(&body.password, &existing).await {
        Ok(true) => {
            return response::error(
                StatusCode::BAD_REQUEST,
                docker_admin_panel_text(&translator, "newPasswordSameAsCurrent"),
            );
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(%error, "failed to verify docker admin password");
            return crate::auth::password::password_hash_error_response(
                &error,
                admin_panel_route_text(&translator, "verifyPasswordFailed"),
            );
        }
    }

    let record = match make_password_record(&body.password, Some(existing.created_at)).await {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(%error, "failed to derive docker admin password hash");
            return crate::auth::password::password_hash_error_response(
                &error,
                admin_panel_text(&translator, "dockerPanel.changePasswordFailed"),
            );
        }
    };
    if let Err(error) = state.storage.store.set_docker_admin_password(&record).await {
        tracing::warn!(%error, "failed to store docker admin password");
        return response::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            admin_panel_text(&translator, "dockerPanel.changePasswordFailed"),
        );
    }

    let session_ttl_seconds = session_ttl_seconds();
    let password_revision = docker_admin_password_revision(&record);
    let session = match create_panel_session(
        &state,
        &headers,
        session_ttl_seconds,
        &password_revision,
    )
    .await
    {
        Ok(session) => session,
        Err(error) => {
            tracing::warn!(%error, "failed to create docker admin session after password change");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "createSessionFailed"),
            );
        }
    };

    panel_success_with_cookie(
        &state,
        &headers,
        runtime.enabled,
        Some(&session),
        cookies::admin_panel_cookie(
            &session.id,
            session_ttl_seconds,
            http_utils::is_secure_request(&headers, &uri),
        ),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/api/admin/panel/login",
    tag = "panel",
    operation_id = "post_api_admin_panel_login",
    request_body = serde_json::Value,
    responses((status = 200, description = "Admin panel login result"))
)]
async fn login(
    State(state): State<AppState>,
    Extension(runtime): Extension<PanelRuntime>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<LoginBody>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    if !runtime.enabled {
        return match build_bootstrap_state(&state, &headers, false).await {
            Ok(data) => response::ok(data).into_response(),
            Err(_) => response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadStateFailed"),
            ),
        };
    }

    let client_ip = client_ip_for_tracking(&headers);
    match ensure_login_allowed(&state, &client_ip).await {
        Ok(Some((retry_after, blocked_until))) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(
                    header::RETRY_AFTER,
                    HeaderValue::from_str(&retry_after.to_string())
                        .unwrap_or_else(|_| HeaderValue::from_static("1")),
                )],
                Json(json!({
                    "success": false,
                    "message": admin_panel_text_params(
                        &translator,
                        "dockerPanel.tooManyAttemptsWithRetry",
                        &[("seconds", retry_after.to_string())],
                    ),
                    "retryAfter": retry_after,
                    "blockedUntil": blocked_until
                })),
            )
                .into_response();
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "failed to inspect docker admin login backoff");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "checkLoginRateLimitFailed"),
            );
        }
    }

    let Some(password_record) = (match state.storage.store.docker_admin_password().await {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(%error, "failed to load docker admin password");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadPasswordFailed"),
            );
        }
    }) else {
        return response::error(
            StatusCode::CONFLICT,
            admin_panel_text(&translator, "dockerPanel.passwordSetupRequired"),
        );
    };

    match verify_password(&body.password, &password_record).await {
        Ok(true) => {}
        Ok(false) => {
            let (retry_after, blocked_until) =
                match register_login_failure(&state, &client_ip).await {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::warn!(%error, "failed to register docker admin login failure");
                        (2, time_utils::now_ms() + 2000)
                    }
                };
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(
                    header::RETRY_AFTER,
                    HeaderValue::from_str(&retry_after.to_string())
                        .unwrap_or_else(|_| HeaderValue::from_static("1")),
                )],
                Json(json!({
                    "success": false,
                    "message": admin_panel_text_params(
                        &translator,
                        "dockerPanel.passwordIncorrectWithRetry",
                        &[("seconds", retry_after.to_string())],
                    ),
                    "retryAfter": retry_after,
                    "blockedUntil": blocked_until
                })),
            )
                .into_response();
        }
        Err(error) => {
            tracing::warn!(%error, "failed to verify docker admin password");
            return crate::auth::password::password_hash_error_response(
                &error,
                admin_panel_route_text(&translator, "verifyPasswordFailed"),
            );
        }
    }

    let _ = state
        .storage
        .store
        .reset_docker_admin_login_attempt(&client_ip)
        .await;
    let ttl = if body.remember_me {
        REMEMBER_ME_SESSION_TTL_SECONDS
    } else {
        session_ttl_seconds()
    };
    let password_revision = docker_admin_password_revision(&password_record);
    let session = match create_panel_session(&state, &headers, ttl, &password_revision).await {
        Ok(session) => session,
        Err(error) => {
            tracing::warn!(%error, "failed to create docker admin session");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "createSessionFailed"),
            );
        }
    };

    panel_success_with_cookie(
        &state,
        &headers,
        runtime.enabled,
        Some(&session),
        cookies::admin_panel_cookie(
            &session.id,
            ttl,
            http_utils::is_secure_request(&headers, &uri),
        ),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/api/admin/panel/logout",
    tag = "panel",
    operation_id = "post_api_admin_panel_logout",
    responses((status = 200, description = "Admin panel logout result"))
)]
async fn logout(
    State(state): State<AppState>,
    Extension(runtime): Extension<PanelRuntime>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Some(session_id) = cookies::read_cookie(&headers, ADMIN_PANEL_SESSION_COOKIE_NAME) {
        let _ = state
            .storage
            .store
            .delete_docker_admin_session(&session_id)
            .await;
    }
    panel_success_with_cookie(
        &state,
        &headers,
        runtime.enabled,
        None,
        cookies::admin_panel_clear_cookie(http_utils::is_secure_request(&headers, &uri)),
    )
    .await
}

async fn panel_success_with_cookie(
    state: &AppState,
    headers: &HeaderMap,
    runtime_enabled: bool,
    new_session: Option<&DockerAdminSessionRecord>,
    cookie: String,
) -> Response {
    let data = match build_bootstrap_state_with_session(
        state,
        headers,
        runtime_enabled,
        new_session,
    )
    .await
    {
        Ok(data) => data,
        Err(error) => {
            let translator = Translator::from_state(state).await;
            tracing::warn!(%error, "failed to build docker admin bootstrap state");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                admin_panel_route_text(&translator, "loadStateFailed"),
            );
        }
    };
    (
        [(
            header::SET_COOKIE,
            HeaderValue::from_str(&cookie).unwrap_or_else(|_| HeaderValue::from_static("")),
        )],
        Json(ApiEnvelope {
            success: true,
            code: None,
            message: None,
            data: Some(data),
        }),
    )
        .into_response()
}

async fn build_bootstrap_state(
    state: &AppState,
    headers: &HeaderMap,
    runtime_enabled: bool,
) -> anyhow::Result<Value> {
    build_bootstrap_state_with_session(state, headers, runtime_enabled, None).await
}

async fn build_bootstrap_state_with_session(
    state: &AppState,
    headers: &HeaderMap,
    runtime_enabled: bool,
    new_session: Option<&DockerAdminSessionRecord>,
) -> anyhow::Result<Value> {
    let locale = state.storage.store.locale().await?;
    let appearance = state.storage.store.appearance().await?;
    let deployment_target = runtime_profile::deployment_target(state);

    if !runtime_enabled {
        return Ok(json!({
            "deployment_target": deployment_target,
            "enabled": false,
            "password_configured": false,
            "authenticated": true,
            "auth_source": null,
            "session_expires_at": null,
            "locale": locale,
            "appearance": appearance
        }));
    }

    let password_configured = state.storage.store.docker_admin_password().await?.is_some();
    let auth_context = if let Some(session) = new_session {
        json!({
            "authenticated": true,
            "auth_source": "panel_session",
            "session_expires_at": session.expires_at
        })
    } else {
        resolve_panel_auth_context(state, headers).await?
    };

    Ok(json!({
        "deployment_target": deployment_target,
        "enabled": true,
        "password_configured": password_configured,
        "authenticated": auth_context.get("authenticated").and_then(Value::as_bool).unwrap_or(false),
        "auth_source": auth_context.get("auth_source").cloned().unwrap_or(Value::Null),
        "session_expires_at": auth_context.get("session_expires_at").cloned().unwrap_or(Value::Null),
        "locale": locale,
        "appearance": appearance
    }))
}

pub(crate) async fn resolve_panel_auth_context(
    state: &AppState,
    headers: &HeaderMap,
) -> anyhow::Result<Value> {
    'panel_session: {
        if let Some(session_id) = cookies::read_cookie(headers, ADMIN_PANEL_SESSION_COOKIE_NAME)
            && let Some(mut record) = state
                .storage
                .store
                .docker_admin_session(&session_id)
                .await?
        {
            let now = time_utils::now_ms();
            if time_utils::parse_iso_ms(&record.expires_at).is_some_and(|expires| expires > now) {
                let Some(password) = state.storage.store.docker_admin_password().await? else {
                    let _ = state
                        .storage
                        .store
                        .delete_docker_admin_session(&session_id)
                        .await;
                    break 'panel_session;
                };
                if !panel_session_password_revision_is_current(&mut record, &password) {
                    let _ = state
                        .storage
                        .store
                        .delete_docker_admin_session(&session_id)
                        .await;
                    break 'panel_session;
                }
                let current_ip = client_ip_for_tracking(headers);
                let current_user_agent = user_agent_for_tracking(headers);
                let previous_ip = record.ip.clone();
                let (ip_needs_update, ip_changed) =
                    panel_session_ip_transition(&previous_ip, &current_ip);
                let user_agent_changed = record.user_agent != current_user_agent;
                let session_audit_id = panel_session_audit_id(&session_id);
                let strict_binding_mismatch = panel_session_binding()
                    == PanelSessionBinding::Strict
                    && (ip_changed || user_agent_changed);

                if strict_binding_mismatch {
                    tracing::warn!(
                        session_id = %session_audit_id,
                        %ip_changed,
                        %user_agent_changed,
                        "rejected docker admin session fingerprint drift in strict mode"
                    );
                } else {
                    if ip_needs_update || user_agent_changed {
                        tracing::warn!(
                            session_id = %session_audit_id,
                            %ip_needs_update,
                            %ip_changed,
                            %user_agent_changed,
                            "accepted docker admin session fingerprint drift in soft mode"
                        );
                        if ip_needs_update {
                            record.ip = current_ip.clone();
                        }
                        record.user_agent = current_user_agent;
                    }
                    record.ttl_seconds = normalize_session_record_ttl(record.ttl_seconds);
                    record.updated_at = time_utils::now_iso();
                    record.expires_at = time_utils::iso_after_seconds(record.ttl_seconds);
                    let session_still_exists = state
                        .storage
                        .store
                        .refresh_docker_admin_session_if_exists(&record)
                        .await?;
                    if !session_still_exists {
                        tracing::info!(
                            session_id = %session_audit_id,
                            "docker admin session was revoked while it was being refreshed"
                        );
                    } else {
                        if ip_changed
                            && let Err(error) = system_events::publish_auth_session_ip_drift_event(
                                state,
                                json!({
                                    "session_id": session_audit_id,
                                    "auth_method": "PASSWORD",
                                    "credential_name": "Docker Admin Panel",
                                    "drift_source": "docker_admin_panel",
                                    "from_ip": previous_ip,
                                    "to_ip": current_ip,
                                    "user_agent_changed": user_agent_changed,
                                }),
                            )
                            .await
                        {
                            tracing::warn!(%error, session_id = %session_audit_id, "failed to publish docker admin session IP drift event");
                        }
                        return Ok(json!({
                            "authenticated": true,
                            "auth_source": "panel_session",
                            "session_expires_at": record.expires_at,
                            "session_ttl_seconds": record.ttl_seconds
                        }));
                    }
                }
            } else {
                let _ = state
                    .storage
                    .store
                    .delete_docker_admin_session(&session_id)
                    .await;
            }
        }
    }

    if let Some(session_id) = cookies::read_cookie(headers, SESSION_COOKIE_NAME)
        && let Some(session) = state.storage.store.get_session(&session_id).await?
        && is_docker_admin_panel_reauth_session_allowed(state, &session).await?
    {
        return Ok(json!({
            "authenticated": true,
            "auth_source": "reauth_session",
            "session_expires_at": session.expires_at
        }));
    }

    panel_unauthenticated_context()
}

fn panel_unauthenticated_context() -> anyhow::Result<Value> {
    Ok(json!({
        "authenticated": false,
        "auth_source": null,
        "session_expires_at": null
    }))
}

fn panel_session_binding() -> PanelSessionBinding {
    match env::var("DOCKER_ADMIN_SESSION_BINDING")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "strict" => PanelSessionBinding::Strict,
        _ => PanelSessionBinding::Soft,
    }
}

fn panel_session_audit_id(session_id: &str) -> String {
    let digest = crypto_utils::sha256_hex_str(session_id);
    format!("docker-panel:{}", &digest[..16])
}

async fn is_docker_admin_panel_reauth_session_allowed(
    state: &AppState,
    session: &crate::store::LoginSession,
) -> anyhow::Result<bool> {
    if session
        .expires_at
        .as_deref()
        .and_then(time_utils::parse_iso_ms)
        .is_none_or(|expires| expires <= time_utils::now_ms())
    {
        return Ok(false);
    }
    if session.method.eq_ignore_ascii_case("PASSWORD") {
        let Some(account) = state
            .storage
            .store
            .get_auth_account(&session.credential_id)
            .await?
        else {
            return Ok(false);
        };
        return Ok(has_docker_admin_panel_access_scope(
            &crate::store::normalize_totp_access_scopes(account.access_scopes),
        ));
    }
    let totps = state.storage.store.get_totps().await?;
    Ok(is_docker_admin_panel_totp_reauth_session_allowed(
        session, &totps,
    ))
}

fn is_docker_admin_panel_totp_reauth_session_allowed(
    session: &crate::store::LoginSession,
    totps: &[crate::store::TotpCredential],
) -> bool {
    if session.totp_id.trim().is_empty() {
        return false;
    }
    totps
        .iter()
        .find(|credential| credential.id == session.totp_id)
        .is_some_and(|credential| has_docker_admin_panel_access_scope(&credential.access_scopes))
}

fn has_docker_admin_panel_access_scope(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item.as_str()
                .map(str::trim)
                .is_some_and(|scope| scope == "docker_admin_panel")
        })
    })
}

async fn create_panel_session(
    state: &AppState,
    headers: &HeaderMap,
    ttl_seconds: i64,
    password_revision: &str,
) -> anyhow::Result<DockerAdminSessionRecord> {
    let ttl_seconds = normalize_session_create_ttl(ttl_seconds);
    let now = time_utils::now_iso();
    let record = DockerAdminSessionRecord {
        id: hex::encode(random_bytes::<32>()),
        created_at: now.clone(),
        updated_at: now,
        expires_at: time_utils::iso_after_seconds(ttl_seconds),
        ttl_seconds,
        password_revision: password_revision.to_string(),
        ip: client_ip_for_tracking(headers),
        user_agent: user_agent_for_tracking(headers),
    };
    state
        .storage
        .store
        .set_docker_admin_session(&record)
        .await?;
    let current_password_revision = state
        .storage
        .store
        .docker_admin_password()
        .await?
        .map(|password| docker_admin_password_revision(&password));
    if current_password_revision.as_deref() != Some(password_revision) {
        let _ = state
            .storage
            .store
            .delete_docker_admin_session(&record.id)
            .await;
        anyhow::bail!("docker admin password changed while creating a session");
    }
    Ok(record)
}

fn docker_admin_password_revision(record: &DockerAdminPasswordRecord) -> String {
    crypto_utils::sha256_hex_str(&format!(
        "{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}",
        record.algorithm,
        record.salt,
        record.hash,
        record.n,
        record.r,
        record.p,
        record.key_length,
        record.created_at,
        record.updated_at,
    ))
}

fn panel_session_password_revision_is_current(
    session: &mut DockerAdminSessionRecord,
    password: &DockerAdminPasswordRecord,
) -> bool {
    let current_revision = docker_admin_password_revision(password);
    if !session.password_revision.is_empty() {
        return bool::from(
            session
                .password_revision
                .as_bytes()
                .ct_eq(current_revision.as_bytes()),
        );
    }

    let legacy_session_is_newer_than_password = time_utils::parse_iso_ms(&password.updated_at)
        .zip(time_utils::parse_iso_ms(&session.created_at))
        .is_some_and(|(password_updated_at, session_created_at)| {
            password_updated_at <= session_created_at
        });
    if legacy_session_is_newer_than_password {
        session.password_revision = current_revision;
    }
    legacy_session_is_newer_than_password
}

fn session_ttl_seconds() -> i64 {
    env::var("DOCKER_ADMIN_SESSION_TTL_SECONDS")
        .ok()
        .and_then(|value| crate::node_compat::parse_i64_prefix_trim_start(&value))
        .map(|value| value.clamp(MIN_SESSION_TTL_SECONDS, MAX_SESSION_TTL_SECONDS))
        .unwrap_or(DEFAULT_SESSION_TTL_SECONDS)
}

fn normalize_session_create_ttl(ttl_seconds: i64) -> i64 {
    if ttl_seconds > 0 {
        ttl_seconds
    } else {
        session_ttl_seconds()
    }
}

fn normalize_session_record_ttl(ttl_seconds: i64) -> i64 {
    if ttl_seconds > 0 {
        ttl_seconds
    } else {
        session_ttl_seconds()
    }
}

async fn make_password_record(
    password: &str,
    created_at: Option<String>,
) -> anyhow::Result<DockerAdminPasswordRecord> {
    let now = time_utils::now_iso();
    let salt = hex::encode(random_bytes::<16>());
    let hash = derive_password_hash(
        password,
        &salt,
        SCRYPT_N,
        SCRYPT_R,
        SCRYPT_P,
        SCRYPT_KEY_LENGTH,
    )
    .await?;
    Ok(DockerAdminPasswordRecord {
        algorithm: "scrypt".to_string(),
        salt,
        hash,
        n: SCRYPT_N,
        r: SCRYPT_R,
        p: SCRYPT_P,
        key_length: SCRYPT_KEY_LENGTH,
        created_at: created_at.unwrap_or_else(|| now.clone()),
        updated_at: now,
    })
}

async fn verify_password(
    password: &str,
    record: &DockerAdminPasswordRecord,
) -> anyhow::Result<bool> {
    if password.len() > crate::auth::password::MAX_AUTH_PASSWORD_BYTES
        || record.algorithm != "scrypt"
    {
        return Ok(false);
    }
    let expected = derive_password_hash(
        password,
        &record.salt,
        record.n.max(2),
        record.r.max(1),
        record.p.max(1),
        record.key_length.max(1),
    )
    .await?;
    Ok(expected
        .as_bytes()
        .ct_eq(record.hash.as_bytes())
        .unwrap_u8()
        == 1)
}

fn validate_password(password: &str) -> Result<(), &'static str> {
    if password.len() < 6 {
        return Err("passwordTooShort");
    }
    if password.len() > 128 {
        return Err("passwordTooLong");
    }
    if password.chars().any(char::is_whitespace) {
        return Err("passwordWhitespace");
    }
    if !password.chars().any(|value| value.is_ascii_alphabetic())
        || !password.chars().any(|value| value.is_ascii_digit())
    {
        return Err("passwordNeedsLettersAndNumbers");
    }
    Ok(())
}

async fn ensure_login_allowed(state: &AppState, ip: &str) -> anyhow::Result<Option<(i64, i64)>> {
    let Some(record) = state.storage.store.docker_admin_login_attempt(ip).await? else {
        return Ok(None);
    };
    let now = time_utils::now_ms();
    if record.blocked_until <= now {
        return Ok(None);
    }
    Ok(Some((
        ((record.blocked_until - now).max(1000) + 999) / 1000,
        record.blocked_until,
    )))
}

async fn register_login_failure(state: &AppState, ip: &str) -> anyhow::Result<(i64, i64)> {
    state
        .storage
        .store
        .register_docker_admin_login_failure(ip)
        .await
        .map_err(Into::into)
}

fn client_ip_for_tracking(headers: &HeaderMap) -> String {
    let ip = http_utils::normalize_session_client_ip(&http_utils::get_client_ip(headers));
    if ip.is_empty() {
        "unknown".to_string()
    } else {
        ip
    }
}

fn panel_session_ip_transition(previous_ip: &str, current_ip: &str) -> (bool, bool) {
    let previous_ip = http_utils::normalize_session_client_ip(previous_ip);
    let current_ip = http_utils::normalize_session_client_ip(current_ip);
    let needs_update = !current_ip.is_empty() && previous_ip != current_ip;
    let is_real_drift = needs_update && !previous_ip.is_empty();
    (needs_update, is_real_drift)
}

fn user_agent_for_tracking(headers: &HeaderMap) -> String {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().chars().take(512).collect::<String>())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

async fn save_config_section(
    state: &AppState,
    key: &str,
    value: Value,
) -> crate::storage::StorageResult<()> {
    let mut config = state.storage.store.get_config().await?;
    if !config.is_object() {
        config = crate::store::default_config();
    }
    if let Some(object) = config.as_object_mut() {
        object.insert(key.to_string(), value);
    }
    state.storage.store.save_config(&config).await
}

pub(crate) fn normalize_locale_config(value: &Value) -> Value {
    let locale = value
        .get("default_locale")
        .and_then(Value::as_str)
        .unwrap_or("zh-CN");
    let default_locale = match locale {
        "zh-CN" | "zh-Hant" | "en" | "ko-KR" | "ja-JP" => locale,
        _ => "zh-CN",
    };
    json!({ "default_locale": default_locale })
}

fn normalize_appearance_config(value: &Value) -> Value {
    let preset = value
        .get("theme_color_preset")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let theme_color_preset = match preset {
        "default" | "hermes_orange" | "prussian_blue" | "dynamic_white" => preset,
        _ => "default",
    };
    json!({ "theme_color_preset": theme_color_preset })
}

use crate::crypto_utils::random_bytes;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::EnvGuard;

    fn with_env_var<T>(key: &str, run: impl FnOnce(&EnvGuard) -> T) -> T {
        let env = EnvGuard::new(&[key]);
        run(&env)
    }

    async fn panel_test_state(name: &str) -> (tempfile::TempDir, AppState) {
        let directory = tempfile::tempdir().expect("temporary panel database");
        let mut settings = {
            let _environment = EnvGuard::new(&[]);
            crate::settings::Settings::from_env()
        };
        settings.data_dir = directory.path().join("data");
        settings.gateway_config_dir = directory.path().join("gateway");
        settings.sqlite_path = directory.path().join("fn-knock.sqlite3");
        settings.internal_rpc_token = format!("admin-panel-{name}-test");
        let state = AppState::new(settings).await.expect("panel test state");
        (directory, state)
    }

    #[test]
    fn validates_docker_admin_password_rules() {
        assert!(validate_password("abc123").is_ok());
        assert!(validate_password("abc12").is_err());
        assert!(validate_password("abcdef").is_err());
        assert!(validate_password("123456").is_err());
        assert!(validate_password("abc 123").is_err());
        assert!(validate_password("abc\u{0085}123").is_err());
        assert!(validate_password("abc\u{feff}123").is_ok());
    }

    #[test]
    fn localizes_admin_panel_route_and_password_text() {
        let zh = Translator::new("zh-CN");
        assert_eq!(
            admin_panel_route_text(&zh, "loadStateFailed"),
            "加载管理面板状态失败"
        );
        assert_eq!(
            docker_admin_panel_text(&zh, validate_password("abc12").unwrap_err()),
            "管理面板密码至少需要 6 位"
        );
    }

    #[tokio::test]
    async fn verifies_scrypt_password_record() {
        let record = make_password_record("abc123", None)
            .await
            .expect("make record");
        assert!(
            verify_password("abc123", &record)
                .await
                .expect("verify password")
        );
        assert!(
            !verify_password("wrong123", &record)
                .await
                .expect("verify wrong password")
        );
        assert_eq!(record.n, 16_384);
        assert_eq!(record.r, 8);
        assert_eq!(record.p, 1);
        assert_eq!(record.key_length, 64);
    }

    #[tokio::test]
    async fn concurrent_panel_bootstrap_installs_only_one_password() {
        let (_directory, state) = panel_test_state("concurrent-bootstrap").await;
        let first_password = "first-password123";
        let second_password = "second-password456";
        let setup = |password: &str| {
            set_password(
                State(state.clone()),
                Extension(PanelRuntime { enabled: true }),
                HeaderMap::new(),
                Uri::from_static("/api/admin/panel/password"),
                Json(PasswordBody {
                    password: password.to_string(),
                }),
            )
        };
        let (first, second) = tokio::join!(setup(first_password), setup(second_password));
        let (winner, winner_password, loser, loser_password) = if first.status() == StatusCode::OK {
            (first, first_password, second, second_password)
        } else {
            (second, second_password, first, first_password)
        };
        assert_eq!(winner.status(), StatusCode::OK);
        assert!(winner.headers().contains_key(header::SET_COOKIE));
        assert_eq!(loser.status(), StatusCode::BAD_REQUEST);
        assert!(!loser.headers().contains_key(header::SET_COOKIE));
        let record = state
            .storage
            .store
            .docker_admin_password()
            .await
            .expect("read installed password")
            .expect("one bootstrap won");
        assert!(verify_password(winner_password, &record).await.unwrap());
        assert!(!verify_password(loser_password, &record).await.unwrap());
    }

    #[tokio::test]
    async fn oversized_panel_password_fails_before_hash_validation() {
        let mut record = test_password_record("2026-01-01T00:00:00Z");
        record.n = 3;
        assert!(
            !verify_password(
                &"x".repeat(crate::auth::password::MAX_AUTH_PASSWORD_BYTES + 1),
                &record,
            )
            .await
            .expect("oversized input is an ordinary failed verification")
        );
    }

    #[test]
    fn docker_admin_session_ttl_matches_node_env_rules() {
        with_env_var("DOCKER_ADMIN_SESSION_TTL_SECONDS", |env| {
            env.remove("DOCKER_ADMIN_SESSION_TTL_SECONDS");
            assert_eq!(session_ttl_seconds(), DEFAULT_SESSION_TTL_SECONDS);

            env.set("DOCKER_ADMIN_SESSION_TTL_SECONDS", "60s");
            assert_eq!(session_ttl_seconds(), MIN_SESSION_TTL_SECONDS);

            env.set("DOCKER_ADMIN_SESSION_TTL_SECONDS", "3600.9");
            assert_eq!(session_ttl_seconds(), 3600);

            env.set("DOCKER_ADMIN_SESSION_TTL_SECONDS", "999999999");
            assert_eq!(session_ttl_seconds(), MAX_SESSION_TTL_SECONDS);

            env.set("DOCKER_ADMIN_SESSION_TTL_SECONDS", "nope");
            assert_eq!(session_ttl_seconds(), DEFAULT_SESSION_TTL_SECONDS);
        });
    }

    #[test]
    fn docker_admin_session_record_ttl_falls_back_like_node() {
        with_env_var("DOCKER_ADMIN_SESSION_TTL_SECONDS", |env| {
            env.set("DOCKER_ADMIN_SESSION_TTL_SECONDS", "7200");
            assert_eq!(normalize_session_create_ttl(0), 7200);
            assert_eq!(normalize_session_record_ttl(-1), 7200);
            assert_eq!(
                normalize_session_create_ttl(REMEMBER_ME_SESSION_TTL_SECONDS),
                REMEMBER_ME_SESSION_TTL_SECONDS
            );
            assert_eq!(normalize_session_record_ttl(42), 42);
        });
    }

    #[test]
    fn docker_admin_session_binding_defaults_to_soft_and_accepts_strict() {
        with_env_var("DOCKER_ADMIN_SESSION_BINDING", |env| {
            env.remove("DOCKER_ADMIN_SESSION_BINDING");
            assert_eq!(panel_session_binding(), PanelSessionBinding::Soft);

            env.set("DOCKER_ADMIN_SESSION_BINDING", " STRICT ");
            assert_eq!(panel_session_binding(), PanelSessionBinding::Strict);

            env.set("DOCKER_ADMIN_SESSION_BINDING", "invalid");
            assert_eq!(panel_session_binding(), PanelSessionBinding::Soft);
        });
    }

    #[test]
    fn docker_admin_session_ignores_loopback_ip_observations_and_repairs_legacy_values() {
        for value in ["127.0.0.1", "::1", "localhost", ":::1"] {
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-forwarded-for",
                HeaderValue::from_str(value).expect("tracking IP header"),
            );
            assert_eq!(client_ip_for_tracking(&headers), "unknown");
            assert_eq!(
                panel_session_ip_transition("203.0.113.10", value),
                (false, false)
            );
        }

        assert_eq!(
            panel_session_ip_transition("127.0.0.1", "203.0.113.10"),
            (true, false)
        );
        assert_eq!(
            panel_session_ip_transition("203.0.113.10", "198.51.100.20"),
            (true, true)
        );
        assert_eq!(
            panel_session_ip_transition("203.0.113.10", "203.0.113.10"),
            (false, false)
        );
    }

    #[tokio::test]
    async fn docker_admin_loopback_refresh_preserves_session_and_emits_no_drift_event() {
        let (_directory, state) = panel_test_state("loopback-refresh").await;
        let environment = EnvGuard::new(&["DOCKER_ADMIN_SESSION_BINDING"]);
        environment.remove("DOCKER_ADMIN_SESSION_BINDING");
        let password = test_password_record(&time_utils::now_iso());
        let password_revision = docker_admin_password_revision(&password);
        state
            .storage
            .store
            .set_docker_admin_password(&password)
            .await
            .expect("panel password");
        let mut session = test_panel_session(&time_utils::now_iso(), &password_revision);
        session.expires_at = time_utils::iso_after_seconds(3_600);
        session.ip = "203.0.113.10".to_string();
        state
            .storage
            .store
            .set_docker_admin_session(&session)
            .await
            .expect("panel session");

        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{ADMIN_PANEL_SESSION_COOKIE_NAME}={}", session.id))
                .expect("panel cookie"),
        );
        headers.insert(header::USER_AGENT, HeaderValue::from_static("test"));
        headers.insert("x-forwarded-for", HeaderValue::from_static("[::1]:443"));

        let context = resolve_panel_auth_context(&state, &headers)
            .await
            .expect("loopback panel refresh");
        assert_eq!(
            context.get("authenticated").and_then(Value::as_bool),
            Some(true)
        );
        let stored = state
            .storage
            .store
            .docker_admin_session(&session.id)
            .await
            .expect("panel session lookup")
            .expect("live panel session");
        assert_eq!(stored.ip, "203.0.113.10");

        let events = state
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
            .expect("panel drift events");
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(0));

        let mut legacy = stored;
        legacy.ip = "127.0.0.1".to_string();
        state
            .storage
            .store
            .set_docker_admin_session(&legacy)
            .await
            .expect("legacy panel session");
        headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.20"));
        resolve_panel_auth_context(&state, &headers)
            .await
            .expect("repair legacy panel session");
        assert_eq!(
            state
                .storage
                .store
                .docker_admin_session(&session.id)
                .await
                .expect("repaired panel session lookup")
                .expect("repaired panel session")
                .ip,
            "198.51.100.20"
        );
        let events = state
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
            .expect("repaired panel drift events");
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(0));
    }

    fn test_password_record(updated_at: &str) -> DockerAdminPasswordRecord {
        DockerAdminPasswordRecord {
            algorithm: "scrypt".to_string(),
            salt: "salt".to_string(),
            hash: "hash".to_string(),
            n: SCRYPT_N,
            r: SCRYPT_R,
            p: SCRYPT_P,
            key_length: SCRYPT_KEY_LENGTH,
            created_at: "2026-01-01T00:00:00.000Z".to_string(),
            updated_at: updated_at.to_string(),
        }
    }

    fn test_panel_session(created_at: &str, password_revision: &str) -> DockerAdminSessionRecord {
        DockerAdminSessionRecord {
            id: "session-1".to_string(),
            created_at: created_at.to_string(),
            updated_at: created_at.to_string(),
            expires_at: "2026-01-02T00:00:00.000Z".to_string(),
            ttl_seconds: DEFAULT_SESSION_TTL_SECONDS,
            password_revision: password_revision.to_string(),
            ip: "192.0.2.1".to_string(),
            user_agent: "test".to_string(),
        }
    }

    #[test]
    fn panel_session_password_revision_tracks_password_changes() {
        let password = test_password_record("2026-01-01T01:00:00.000Z");
        let revision = docker_admin_password_revision(&password);
        let mut session = test_panel_session("2026-01-01T02:00:00.000Z", &revision);
        assert!(panel_session_password_revision_is_current(
            &mut session,
            &password
        ));

        let changed_password = test_password_record("2026-01-01T03:00:00.000Z");
        assert!(!panel_session_password_revision_is_current(
            &mut session,
            &changed_password
        ));
    }

    #[test]
    fn legacy_panel_session_is_upgraded_only_when_newer_than_password() {
        let password = test_password_record("2026-01-01T01:00:00.000Z");
        let expected_revision = docker_admin_password_revision(&password);
        let mut safe_legacy = test_panel_session("2026-01-01T02:00:00.000Z", "");
        assert!(panel_session_password_revision_is_current(
            &mut safe_legacy,
            &password
        ));
        assert_eq!(safe_legacy.password_revision, expected_revision);

        let mut stale_legacy = test_panel_session("2026-01-01T00:30:00.000Z", "");
        assert!(!panel_session_password_revision_is_current(
            &mut stale_legacy,
            &password
        ));
        assert!(stale_legacy.password_revision.is_empty());
    }

    #[test]
    fn admin_auth_required_response_has_explicit_marker() {
        let response = admin_auth_required_response(response::error(
            StatusCode::UNAUTHORIZED,
            "sign in required".to_string(),
        ));
        assert_eq!(
            response
                .headers()
                .get(ADMIN_AUTH_RESPONSE_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some("required")
        );
    }

    #[test]
    fn panel_session_refresh_cookie_uses_stored_rolling_ttl_only_for_panel_sessions() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("fn-knock-admin-panel-session=random-session"),
        );
        let context = json!({
            "authenticated": true,
            "auth_source": "panel_session",
            "session_ttl_seconds": REMEMBER_ME_SESSION_TTL_SECONDS,
        });
        let cookie = panel_session_refresh_cookie(&context, &headers, true)
            .expect("panel session should refresh its browser cookie");
        assert!(cookie.starts_with("fn-knock-admin-panel-session=random-session;"));
        assert!(cookie.contains("Max-Age=2592000"));
        assert!(cookie.contains("Secure"));

        let reauth_context = json!({
            "authenticated": true,
            "auth_source": "reauth_session",
            "session_ttl_seconds": REMEMBER_ME_SESSION_TTL_SECONDS,
        });
        assert!(panel_session_refresh_cookie(&reauth_context, &headers, true).is_none());
    }

    #[test]
    fn panel_session_refresh_does_not_override_a_rotated_session_cookie() {
        let mut response = Response::new(Body::empty());
        response.headers_mut().append(
            header::SET_COOKIE,
            HeaderValue::from_static("fn-knock-admin-panel-session=new-session; Path=/"),
        );

        append_panel_session_refresh_cookie(
            &mut response,
            Some("fn-knock-admin-panel-session=old-session; Path=/".to_string()),
        );

        let values = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>();
        assert_eq!(
            values,
            vec!["fn-knock-admin-panel-session=new-session; Path=/"]
        );
    }

    #[test]
    fn docker_admin_reauth_session_requires_access_scope() {
        let session = crate::store::LoginSession {
            totp_id: "totp-1".to_string(),
            method: "totp".to_string(),
            credential_id: "totp-1".to_string(),
            credential_name: "Admin".to_string(),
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
            ip: "127.0.0.1".to_string(),
            user_agent: "test".to_string(),
            login_time: time_utils::now_iso(),
            expires_at: Some(time_utils::iso_after_seconds(60)),
            ip_location: None,
        };
        let allowed = crate::store::TotpCredential {
            id: "totp-1".to_string(),
            secret: "secret".to_string(),
            comment: String::new(),
            created_at: String::new(),
            access_scopes: json!(["docker_admin_panel"]),
            subdomain_access: Value::Null,
        };
        let denied = crate::store::TotpCredential {
            access_scopes: json!(["other"]),
            ..allowed.clone()
        };

        assert!(is_docker_admin_panel_totp_reauth_session_allowed(
            &session,
            &[allowed]
        ));
        assert!(!is_docker_admin_panel_totp_reauth_session_allowed(
            &session,
            &[denied]
        ));
        assert!(has_docker_admin_panel_access_scope(&json!([
            " docker_admin_panel "
        ])));
        assert!(!has_docker_admin_panel_access_scope(&json!(["other"])));
    }

    #[test]
    fn normalizes_locale_and_appearance_config() {
        assert_eq!(
            normalize_locale_config(&json!({ "default_locale": "en" })),
            json!({ "default_locale": "en" })
        );
        assert_eq!(
            normalize_locale_config(&json!({ "default_locale": "xx" })),
            json!({ "default_locale": "zh-CN" })
        );
        assert_eq!(
            normalize_appearance_config(&json!({ "theme_color_preset": "prussian_blue" })),
            json!({ "theme_color_preset": "prussian_blue" })
        );
    }

    #[test]
    fn safe_app_config_injects_runtime_capabilities_and_redacts_ssl() {
        let config = build_safe_app_config(
            json!({
                "__fn_knock_internal_host_mappings_generation": {
                    "generation": 42,
                    "host_fingerprint": "internal"
                },
                "ssl": {
                    "cert": "CERT",
                    "key": "KEY",
                    "active_cert_id": "cert-1",
                    "deployment_mode": "single_active",
                    "certificates": [{ "id": "cert-1" }]
                },
                "protocol_mapping_feature": { "enabled": false },
                "locale": { "default_locale": "en" },
                "appearance": { "theme_color_preset": "prussian_blue" },
                "host_mappings": [{
                    "host": "legacy.example.com",
                    "target": "http://127.0.0.1:8080"
                }]
            }),
            RuntimeProfile {
                deployment_target: "fpk".to_string(),
                is_docker: false,
                is_linux: true,
                is_macos: false,
                is_windows: false,
                is_root_process: true,
            },
            json!({ "enabled": true }),
        );
        assert_eq!(
            config.pointer("/runtime_profile/deployment_target"),
            Some(&json!("fpk"))
        );
        assert!(config.get(crate::store::CONFIG_GENERATION_MARKER).is_none());
        assert_eq!(
            config.pointer("/capabilities/host_firewall_available"),
            Some(&json!(true))
        );
        assert_eq!(config.pointer("/ssl/cert"), None);
        assert_eq!(config.pointer("/ssl/key"), None);
        assert_eq!(config.pointer("/ssl/enabled"), Some(&json!(true)));
        assert_eq!(config.pointer("/ssl/certificate_count"), Some(&json!(1)));
        assert!(config.get("terminal_feature").is_none());
        assert_eq!(
            config.pointer("/protocol_mapping_feature/enabled"),
            Some(&json!(true))
        );
        assert_eq!(config.pointer("/host_mapping_groups"), Some(&json!([])));
        assert_eq!(
            config.pointer("/host_mapping_grouped_view"),
            Some(&json!(false))
        );
        assert_eq!(
            config.pointer("/host_mappings/0/group_id"),
            Some(&Value::Null)
        );
    }
}
