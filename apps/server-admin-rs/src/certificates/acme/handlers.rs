use super::*;
use utoipa_axum::{router::OpenApiRouter, routes};

pub(super) fn openapi_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(uninstall_acme))
        .routes(routes!(status))
        .routes(routes!(overview))
        .routes(routes!(dns_providers))
        .routes(routes!(subdomain_recommendation))
        .routes(routes!(init_acme))
        .routes(routes!(save_client_settings_route))
        .routes(routes!(config))
        .routes(routes!(save_config))
        .routes(routes!(applications))
        .routes(routes!(create_application))
        .routes(routes!(application))
        .routes(routes!(update_application))
        .routes(routes!(delete_application))
        .routes(routes!(delete_application_certificate))
        .routes(routes!(sync_application_library))
        .routes(routes!(sync_application_file_output))
        .routes(routes!(deploy_application_certificate))
        .routes(routes!(request_application_certificate))
        .routes(routes!(request_certificate))
        .routes(routes!(stop_active_job))
        .routes(routes!(job))
        .routes(routes!(job_logs))
        .routes(routes!(job_poll))
        .routes(routes!(cert_info))
        .routes(routes!(delete_cert))
        .routes(routes!(cert_download))
        .routes(routes!(deploy_domain_certificate))
}

fn acme_false_message(message: String) -> Response {
    Json(json!({ "success": false, "message": message })).into_response()
}

pub(super) fn build_init_acme_payload(executable_path: PathBuf, client_settings: &Value) -> Value {
    json!({
        "executablePath": executable_path,
        "certificateAuthority": client_settings
            .get("certificateAuthority")
            .cloned()
            .unwrap_or_else(|| json!(DEFAULT_ACME_CERTIFICATE_AUTHORITY)),
    })
}

#[utoipa::path(get, path = "/api/admin/acme/status", tag = "acme", responses((status = 200, description = "ACME status")))]
pub(super) async fn status(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    if let Err(error) = ensure_acme_data_migrated(&state).await {
        tracing::warn!(%error, "failed to migrate ACME data before status");
        return response::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            acme_route_text(&t, "loadStatusFailed"),
        );
    }
    let acme_state = current_acme_install_state(&state, &t).await;
    let client_settings = match ensure_client_settings(&state).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME client settings");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadClientSettingsFailed"),
            );
        }
    };
    let acme_cert = match status_certificate(&state).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME status certificate");
            Value::Null
        }
    };
    let (installed_version, bundled_version) =
        if crate::runtime_profile::deployment_target(&state) == "windows" {
            (None, None)
        } else {
            let installed_script = (acme_state.get("status").and_then(Value::as_str)
                == Some("installed"))
            .then(|| acme_executable_path(&state));
            tokio::task::spawn_blocking(move || {
                let bundle = resolve_bundled_acme_zip_path();
                acme_sh_versions(installed_script.as_deref(), bundle.as_deref())
            })
            .await
            .unwrap_or_default()
        };
    let mut data = acme_state;
    if let Some(object) = data.as_object_mut() {
        object.insert("acmeCert".to_string(), acme_cert);
        object.insert("installedVersion".to_string(), json!(installed_version));
        object.insert("bundledVersion".to_string(), json!(bundled_version));
        object.insert(
            "certificateAuthority".to_string(),
            client_settings
                .get("certificateAuthority")
                .cloned()
                .unwrap_or_else(|| json!(DEFAULT_ACME_CERTIFICATE_AUTHORITY)),
        );
        object.insert(
            "certificateAuthorityUpdatedAt".to_string(),
            client_settings
                .get("updatedAt")
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    response::ok(data).into_response()
}

#[utoipa::path(get, path = "/api/admin/acme/overview", tag = "acme", responses((status = 200, description = "ACME overview")))]
pub(super) async fn overview(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    if let Err(error) = ensure_acme_data_migrated(&state).await {
        tracing::warn!(%error, "failed to migrate ACME data before overview");
        return response::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            acme_route_text(&t, "loadOverviewFailed"),
        );
    }
    let client_settings = match ensure_client_settings(&state).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME client settings for overview");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadClientSettingsFailed"),
            );
        }
    };
    let lock = match get_active_acme_runtime_lock(&state).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load active ACME lock");
            json!({ "locked": false })
        }
    };
    let running_job = if lock.get("locked").and_then(Value::as_bool) == Some(true) {
        if let Some(job_id) = lock
            .get("jobId")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            get_acme_job(&state, &job_id).await.ok().flatten()
        } else {
            None
        }
    } else {
        None
    };
    let applications = match build_application_overview(&state, &t).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to build ACME application overview");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadApplicationOverviewFailed"),
            );
        }
    };
    response::ok(json!({
        "acmeState": current_acme_install_state(&state, &t).await,
        "clientSettings": client_settings,
        "lock": lock,
        "applications": applications,
        "runningJob": running_job.map(|job| json!({
            "id": job.get("id").cloned().unwrap_or(Value::Null),
            "applicationId": job.get("applicationId").cloned().unwrap_or(Value::Null),
            "status": job.get("status").cloned().unwrap_or(Value::Null),
            "progress": job.get("progress").cloned().unwrap_or_else(|| json!(0)),
        })).unwrap_or(Value::Null),
    }))
    .into_response()
}

#[utoipa::path(delete, path = "/api/admin/acme", tag = "acme", responses((status = 200, description = "Uninstalled ACME")))]
pub(super) async fn uninstall_acme(State(state): State<AppState>) -> Response {
    if crate::runtime_profile::deployment_target(&state) == "windows" {
        return delete_resource(State(state)).await;
    }
    let t = Translator::from_state(&state).await;
    if acme_install_is_installing(&state).await {
        return response::error(
            StatusCode::CONFLICT,
            t.t("server.acmeRoutes.installingCannotDelete"),
        );
    }

    let acme_home = acme_home_dir(&state);
    match tokio::fs::remove_dir_all(&acme_home).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            set_acme_install_state(
                &state,
                "error",
                0,
                "deleteFailed",
                &[("detail", error.to_string())],
            )
            .await;
            return response::error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
        }
    }
    set_acme_install_state(&state, "uninstalled", 0, "notInstalled", &[]).await;
    response::ok(current_acme_install_state(&state, &t).await).into_response()
}

#[utoipa::path(post, path = "/api/admin/acme/init", tag = "acme", responses((status = 200, description = "Initialized ACME")))]
pub(super) async fn init_acme(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    let client_settings = match ensure_client_settings(&state).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME client settings before init");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadClientSettingsFailed"),
            );
        }
    };
    if !acme_install_is_installing(&state).await && !acme_executable_path(&state).is_file() {
        let install_state = state.clone();
        let certificate_authority = client_settings
            .get("certificateAuthority")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_ACME_CERTIFICATE_AUTHORITY)
            .to_string();
        state.spawn_background("acme-client-install", async move {
            start_acme_install(install_state, certificate_authority).await;
        });
    }
    response::ok(build_init_acme_payload(
        acme_executable_path(&state),
        &client_settings,
    ))
    .into_response()
}

#[utoipa::path(post, path = "/api/admin/acme/client-settings", tag = "acme", responses((status = 200, description = "Updated ACME client settings")))]
pub(super) async fn save_client_settings_route(
    State(state): State<AppState>,
    req: Request<Body>,
) -> Response {
    let t = Translator::from_state(&state).await;
    if acme_install_is_installing(&state).await {
        return response::error(
            StatusCode::CONFLICT,
            t.t("server.acmeRoutes.installingCannotSwitchCa"),
        );
    }

    let (body, _) = match read_replayable_json_body(req, &t).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let certificate_authority =
        normalize_certificate_authority(body.get("certificateAuthority").and_then(Value::as_str));
    let account_email = body
        .get("accountEmail")
        .and_then(Value::as_str)
        .map(str::trim);
    if account_email.is_some_and(|value| !is_valid_email(value)) {
        return response::error(StatusCode::BAD_REQUEST, "ACME account email is invalid");
    }
    let previous = match ensure_client_settings(&state).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME client settings before save");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadClientSettingsFailed"),
            );
        }
    };
    let next = match save_client_settings_with_email(&state, &certificate_authority, account_email)
        .await
    {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to save ACME client settings");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "saveClientSettingsFailed"),
            );
        }
    };

    let install_state = current_acme_install_state(&state, &t).await;
    if install_state.get("status").and_then(Value::as_str) != Some("installed") {
        let mut data = next;
        data["synced"] = json!(false);
        return response::ok(data).into_response();
    }

    match switch_certificate_authority(&state, &certificate_authority, &t).await {
        Ok(account_email) => {
            let mut data = next;
            data["synced"] = json!(true);
            data["accountEmail"] = json!(account_email);
            data["state"] = current_acme_install_state(&state, &t).await;
            response::ok(data).into_response()
        }
        Err(error) => {
            let previous_ca = previous
                .get("certificateAuthority")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_ACME_CERTIFICATE_AUTHORITY);
            save_client_settings(&state, previous_ca).await.ok();
            tracing::warn!(%error, "failed to switch ACME certificate authority");
            response::error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/config", tag = "acme", responses((status = 200, description = "ACME configuration")))]
pub(super) async fn config(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    match get_acme_settings(&state).await {
        Ok(value) => response::ok(value).into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadConfigFailed"),
            )
        }
    }
}

#[utoipa::path(post, path = "/api/admin/acme/config", tag = "acme", responses((status = 200, description = "Updated ACME configuration")))]
pub(super) async fn save_config(State(state): State<AppState>, req: Request<Body>) -> Response {
    let t = Translator::from_state(&state).await;
    let (body, _) = match read_replayable_json_body(req, &t).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let normalized = match validate_acme_request(&body, &t) {
        Ok(value) => value,
        Err(message) => return response::error(StatusCode::BAD_REQUEST, message),
    };
    let target =
        match resolve_legacy_application_for_mutation(&state, &normalized.domains, &t).await {
            Ok(value) => value,
            Err(error) => {
                return response::error(StatusCode::BAD_REQUEST, error.to_string());
            }
        };
    let target_name = target
        .as_ref()
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);

    match save_acme_application_with_effects(
        &state,
        &t,
        SaveAcmeApplicationInput {
            file_output: body.get("fileOutput").filter(|value| !value.is_null()).cloned(),
            id: target
                .as_ref()
                .and_then(|value| value.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string),
            name: target_name.clone(),
            name_provided: target_name.is_some(),
            domains: normalized.domains,
            dns_type: normalized.dns_type,
            credentials: normalized.credentials,
            renew_enabled: target
                .as_ref()
                .and_then(|value| value.get("renewEnabled"))
                .and_then(Value::as_bool)
                .or(Some(true)),
        },
    )
    .await
    {
        Ok(saved) => response::ok(json!({
                "domains": saved.application.get("domains").cloned().unwrap_or_else(|| json!([])),
                "dnsType": saved.application.get("dnsType").cloned().unwrap_or_else(|| json!("")),
                "credentials": saved.application.get("credentials").cloned().unwrap_or_else(|| json!({})),
                "updatedAt": saved.application.get("updatedAt").cloned().unwrap_or(Value::Null),
            }))
            .into_response(),
        Err(error) => response::error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

#[utoipa::path(post, path = "/api/admin/acme/applications", tag = "acme", responses((status = 200, description = "Created ACME application")))]
pub(super) async fn create_application(
    State(state): State<AppState>,
    req: Request<Body>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let (body, _replayable_req) = match read_replayable_json_body(req, &t).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let submit_now = submit_now_requested(&body);
    let normalized = match validate_acme_request(&body, &t) {
        Ok(value) => value,
        Err(message) => return response::error(StatusCode::BAD_REQUEST, message),
    };
    match save_acme_application_with_effects(
        &state,
        &t,
        SaveAcmeApplicationInput {
            file_output: body
                .get("fileOutput")
                .filter(|value| !value.is_null())
                .cloned(),
            id: None,
            name: body.get("name").and_then(Value::as_str).map(str::to_string),
            name_provided: body.get("name").is_some(),
            domains: normalized.domains,
            dns_type: normalized.dns_type,
            credentials: normalized.credentials,
            renew_enabled: body.get("renewEnabled").and_then(Value::as_bool),
        },
    )
    .await
    {
        Ok(saved) => {
            if submit_now {
                return match start_acme_application_job(
                    state.clone(),
                    application_for_job(&saved.application, &body),
                    "manual_request",
                    t.clone(),
                )
                .await
                {
                    Ok((job, lock)) => response::ok(json!({
                        "application": saved.application,
                        "job": job,
                        "lock": lock,
                    }))
                    .into_response(),
                    Err(error) => response::error(StatusCode::CONFLICT, error.to_string()),
                };
            }
            response::ok(json!({ "application": saved.application })).into_response()
        }
        Err(error) => response::error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

#[utoipa::path(patch, path = "/api/admin/acme/applications/{id}", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "Updated ACME application")))]
pub(super) async fn update_application(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: Request<Body>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let (body, _replayable_req) = match read_replayable_json_body(req, &t).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let submit_now = submit_now_requested(&body);
    let existing = match find_acme_application(&state, &id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound"));
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME application before update");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "updateApplicationFailed"),
            );
        }
    };
    let normalized = match validate_acme_request(&body, &t) {
        Ok(value) => value,
        Err(message) => return response::error(StatusCode::BAD_REQUEST, message),
    };
    let mut reservation = if submit_now {
        let pending = build_pending_acme_application_for_update(&existing, &body, &normalized);
        match reserve_acme_application_job(&state, &pending, "manual_request", &t).await {
            Ok(reservation) => Some(reservation),
            Err(error) => return response::error(StatusCode::CONFLICT, error.to_string()),
        }
    } else {
        None
    };
    match save_acme_application_with_effects(
        &state,
        &t,
        SaveAcmeApplicationInput {
            file_output: body
                .get("fileOutput")
                .filter(|value| !value.is_null())
                .cloned(),
            id: Some(id),
            name: body.get("name").and_then(Value::as_str).map(str::to_string),
            name_provided: body.get("name").is_some(),
            domains: normalized.domains,
            dns_type: normalized.dns_type,
            credentials: normalized.credentials,
            renew_enabled: body
                .get("renewEnabled")
                .and_then(Value::as_bool)
                .or_else(|| existing.get("renewEnabled").and_then(Value::as_bool)),
        },
    )
    .await
    {
        Ok(saved) => {
            if let Some((job, lock)) = reservation.take() {
                return match run_reserved_acme_application_job(
                    state.clone(),
                    application_for_job(&saved.application, &body),
                    "manual_request",
                    job.clone(),
                    lock.clone(),
                    t.clone(),
                )
                .await
                {
                    Ok((job, lock)) => response::ok(json!({
                        "application": saved.application,
                        "job": job,
                        "lock": lock,
                    }))
                    .into_response(),
                    Err(error) => {
                        let message = error.to_string();
                        fail_reserved_acme_application_job(
                            &state,
                            &saved.application,
                            &job,
                            &lock,
                            &message,
                            &t,
                        )
                        .await
                        .ok();
                        response::error(StatusCode::CONFLICT, message)
                    }
                };
            }
            response::ok(json!({ "application": saved.application })).into_response()
        }
        Err(error) => {
            let message = error.to_string();
            if let Some((job, lock)) = reservation.take() {
                fail_reserved_acme_application_job(&state, &existing, &job, &lock, &message, &t)
                    .await
                    .ok();
            }
            response::error(StatusCode::BAD_REQUEST, message)
        }
    }
}

#[utoipa::path(delete, path = "/api/admin/acme/applications/{id}", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "Deleted ACME application")))]
pub(super) async fn delete_application(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match get_active_acme_runtime_lock(&state).await {
        Ok(lock) if lock.get("locked").and_then(Value::as_bool) == Some(true) => {
            return response::error(
                StatusCode::CONFLICT,
                t.t("server.acmeJobRunner.activeTaskRunning"),
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "failed to check active ACME lock before delete");
            return response::error(StatusCode::BAD_REQUEST, error.to_string());
        }
    }

    match delete_acme_application_internal(&state, &id).await {
        Ok(true) => response::ok(json!({ "id": id })).into_response(),
        Ok(false) => response::error(
            StatusCode::NOT_FOUND,
            t.t("server.acmeRoutes.applicationNotFound"),
        ),
        Err(error) => {
            tracing::warn!(%error, "failed to delete ACME application");
            response::error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

#[utoipa::path(delete, path = "/api/admin/acme/applications/{id}/certificate", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "Deleted ACME application certificate")))]
pub(super) async fn delete_application_certificate(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match delete_acme_application_certificate_internal(&state, &id).await {
        Ok(true) => response::success_empty().into_response(),
        Ok(false) => response::error(
            StatusCode::NOT_FOUND,
            t.t("server.acmeRoutes.applicationNotFound"),
        ),
        Err(error) => {
            tracing::warn!(%error, "failed to delete ACME application certificate");
            response::error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

#[utoipa::path(post, path = "/api/admin/acme/applications/{id}/library/sync", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "Synchronized ACME certificate library")))]
pub(super) async fn sync_application_library(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let application = match find_acme_application(&state, &id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound"));
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME application before library sync");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadApplicationFailed"),
            );
        }
    };
    if get_usable_issued_certificate_for_application(&state, &application)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        return response::error(
            StatusCode::BAD_REQUEST,
            t.t("server.acmeRoutes.noMatchingIssuedCertificate"),
        );
    }
    match save_acme_certificate_to_library_by_application(&state, &application, false, None, &t)
        .await
    {
        Ok(saved) => {
            let certificate_id = saved
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Err(error) = sync_gateway_if_acme_library_touched(&state, &certificate_id).await
            {
                tracing::warn!(%error, "failed to sync gateway after ACME library sync");
                return response::error(StatusCode::BAD_REQUEST, error.to_string());
            }
            response::ok(json!({ "certificateId": certificate_id, "linked": true })).into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "failed to save ACME certificate to library");
            response::error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

#[utoipa::path(post, path = "/api/admin/acme/applications/{id}/deploy", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "Deployed ACME application certificate")))]
pub(super) async fn deploy_application_certificate(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let application = match find_acme_application(&state, &id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound"));
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME application before deploy");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadApplicationFailed"),
            );
        }
    };
    if get_usable_issued_certificate_for_application(&state, &application)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        return response::error(
            StatusCode::BAD_REQUEST,
            t.t("server.acmeRoutes.noMatchingIssuedCertificate"),
        );
    }
    match save_acme_certificate_to_library_by_application(&state, &application, true, None, &t)
        .await
    {
        Ok(_) => match ssl::sync_ssl_deployment_to_gateway(&state, None).await {
            Ok(()) => response::success_message(t.t("server.acmeRoutes.success")).into_response(),
            Err(error) => {
                tracing::warn!(%error, "failed to sync gateway after ACME certificate deploy");
                response::error(StatusCode::BAD_REQUEST, error.to_string())
            }
        },
        Err(error) => {
            tracing::warn!(%error, "failed to deploy ACME certificate from application");
            response::error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

#[utoipa::path(post, path = "/api/admin/acme/applications/{id}/request", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "Requested ACME application certificate")))]
pub(super) async fn request_application_certificate(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let application = match find_acme_application(&state, &id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound"));
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME application before request");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadApplicationFailed"),
            );
        }
    };
    match start_acme_application_job(state.clone(), application, "manual_request", t).await {
        Ok((job, lock)) => response::ok(json!({ "job": job, "lock": lock })).into_response(),
        Err(error) => response::error(StatusCode::CONFLICT, error.to_string()),
    }
}

#[utoipa::path(post, path = "/api/admin/acme/request", tag = "acme", responses((status = 200, description = "Requested legacy ACME certificate")))]
pub(super) async fn request_certificate(
    State(state): State<AppState>,
    req: Request<Body>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let (body, _) = match read_replayable_json_body(req, &t).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let method = body.get("method").and_then(Value::as_str).unwrap_or("dns");
    if method != "dns" {
        return response::error(StatusCode::BAD_REQUEST, t.t("server.acmeRoutes.dns01Only"));
    }
    let normalized = match validate_acme_request(&body, &t) {
        Ok(value) => value,
        Err(message) => return response::error(StatusCode::BAD_REQUEST, message),
    };
    let target =
        match resolve_legacy_application_for_mutation(&state, &normalized.domains, &t).await {
            Ok(value) => value,
            Err(error) => return response::error(StatusCode::BAD_REQUEST, error.to_string()),
        };
    match save_acme_application_with_effects(
        &state,
        &t,
        SaveAcmeApplicationInput {
            file_output: body
                .get("fileOutput")
                .filter(|value| !value.is_null())
                .cloned(),
            id: target
                .as_ref()
                .and_then(|value| value.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string),
            name: target
                .as_ref()
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string),
            name_provided: target
                .as_ref()
                .and_then(|value| value.get("name"))
                .is_some(),
            domains: normalized.domains,
            dns_type: normalized.dns_type,
            credentials: normalized.credentials,
            renew_enabled: target
                .as_ref()
                .and_then(|value| value.get("renewEnabled"))
                .and_then(Value::as_bool)
                .or(Some(true)),
        },
    )
    .await
    {
        Ok(saved) => {
            match start_acme_application_job(state.clone(), saved.application, "manual_request", t)
                .await
            {
                Ok((job, _lock)) => response::ok(json!({ "jobId": job["id"] })).into_response(),
                Err(error) => response::error(StatusCode::CONFLICT, error.to_string()),
            }
        }
        Err(error) => response::error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

#[utoipa::path(post, path = "/api/admin/acme/jobs/active/stop", tag = "acme", responses((status = 200, description = "Stopped active ACME job")))]
pub(super) async fn stop_active_job(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    match stop_active_acme_job(&state, &t).await {
        Ok(value) => response::ok(value).into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to stop active ACME job");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "stopJobFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/dns-providers", tag = "acme", responses((status = 200, description = "ACME DNS providers")))]
pub(super) async fn dns_providers(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    let providers = if crate::runtime_profile::deployment_target(&state) == "windows" {
        windows_acme_dns_providers(&t)
    } else {
        acme_dns_providers(&t)
    };
    response::ok(Value::Array(providers)).into_response()
}

#[utoipa::path(get, path = "/api/admin/acme/subdomain-recommendation", tag = "acme", responses((status = 200, description = "ACME subdomain recommendation")))]
pub(super) async fn subdomain_recommendation(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    match state.storage.store.get_config().await {
        Ok(config) => response::ok(build_subdomain_certificate_recommendation(
            &state, &config, &t,
        ))
        .into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to load config for ACME subdomain recommendation");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadSubdomainRecommendationFailed"),
            )
        }
    }
}

pub(super) async fn build_application_overview(
    state: &AppState,
    t: &Translator,
) -> crate::storage::StorageResult<Vec<Value>> {
    let applications = read_acme_applications(state).await?;
    let issued_certificates = read_issued_certificates(state).await?;
    let ssl_status = ssl::build_ssl_status(state)
        .await
        .unwrap_or_else(|_| json!({ "certificates": [] }));
    let mut output = Vec::new();

    for application in applications {
        let application_id = application
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let issued_certificate = issued_certificates
            .iter()
            .find(|certificate| {
                certificate.get("applicationId").and_then(Value::as_str)
                    == Some(application_id.as_str())
                    && issued_certificate_compatible(&application, certificate)
            })
            .cloned();
        let latest_job = match application.get("latestJobId").and_then(Value::as_str) {
            Some(job_id) => get_acme_job(state, job_id).await?,
            None => None,
        };
        let library_certificate = issued_certificate.as_ref().and_then(|certificate| {
            find_library_certificate(&ssl_status, &application, certificate)
        });

        let mut item = Map::new();
        item.insert(
            "fileOutput".into(),
            normalize_file_output(application.get("fileOutput")),
        );
        item.insert(
            "fileOutputStatus".into(),
            file_output_status_for_certificate(state, &application, issued_certificate.as_ref())
                .await?,
        );
        item.insert(
            "id".to_string(),
            application.get("id").cloned().unwrap_or(Value::Null),
        );
        insert_optional_string(&mut item, "name", application.get("name"));
        item.insert(
            "primaryDomain".to_string(),
            application
                .get("primaryDomain")
                .cloned()
                .unwrap_or(Value::Null),
        );
        item.insert(
            "domains".to_string(),
            application
                .get("domains")
                .cloned()
                .unwrap_or_else(|| json!([])),
        );
        item.insert(
            "dnsType".to_string(),
            application.get("dnsType").cloned().unwrap_or(Value::Null),
        );
        item.insert(
            "providerLabel".to_string(),
            json!(provider_label(
                t,
                application
                    .get("dnsType")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            )),
        );
        item.insert(
            "renewEnabled".to_string(),
            application
                .get("renewEnabled")
                .cloned()
                .unwrap_or(json!(true)),
        );
        item.insert(
            "createdAt".to_string(),
            application.get("createdAt").cloned().unwrap_or(Value::Null),
        );
        item.insert(
            "updatedAt".to_string(),
            application.get("updatedAt").cloned().unwrap_or(Value::Null),
        );
        item.insert(
            "latestJob".to_string(),
            build_latest_job_summary(&application, latest_job.as_ref()),
        );
        item.insert(
            "certificate".to_string(),
            match issued_certificate.as_ref() {
                Some(certificate) => json!({
                    "exists": true,
                    "validFrom": certificate.pointer("/certInfo/validFrom").cloned().unwrap_or(Value::Null),
                    "validTo": certificate.pointer("/certInfo/validTo").cloned().unwrap_or(Value::Null),
                    "dnsNames": certificate.pointer("/certInfo/dnsNames").cloned().unwrap_or_else(|| json!([])),
                    "issuer": certificate.pointer("/certInfo/issuer").cloned().unwrap_or(Value::Null),
                }),
                None => json!({ "exists": false }),
            },
        );
        item.insert(
            "library".to_string(),
            match library_certificate {
                Some(certificate) => json!({
                    "linked": true,
                    "certificateId": certificate.get("id").cloned().unwrap_or(Value::Null),
                    "isActive": certificate.get("is_active").cloned().unwrap_or(json!(false)),
                }),
                None => json!({ "linked": false }),
            },
        );
        output.push(Value::Object(item));
    }

    Ok(output)
}

#[utoipa::path(get, path = "/api/admin/acme/applications", tag = "acme", responses((status = 200, description = "ACME applications")))]
pub(super) async fn applications(State(state): State<AppState>) -> Response {
    let t = Translator::from_state(&state).await;
    match read_acme_applications(&state).await {
        Ok(mut value) => {
            for application in &mut value {
                match file_output_status(&state, application).await {
                    Ok(status) => application["fileOutputStatus"] = status,
                    Err(error) => {
                        return response::error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            error.to_string(),
                        );
                    }
                }
            }
            response::ok(Value::Array(value)).into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME applications");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadApplicationsFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/applications/{id}", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "ACME application")))]
pub(super) async fn application(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match find_acme_application(&state, &id).await {
        Ok(Some(mut value)) => match file_output_status(&state, &value).await {
            Ok(status) => {
                value["fileOutputStatus"] = status;
                response::ok(value).into_response()
            }
            Err(error) => response::error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        },
        Ok(None) => response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound")),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME application");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadApplicationFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/jobs/{id}", tag = "acme", params(("id" = String, Path, description = "ACME job identifier")), responses((status = 200, description = "ACME job")))]
pub(super) async fn job(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let t = Translator::from_state(&state).await;
    match get_acme_job(&state, &id).await {
        Ok(Some(value)) => response::ok(value).into_response(),
        Ok(None) => response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound")),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME job");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadJobFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/jobs/{id}/logs", tag = "acme", params(("id" = String, Path, description = "ACME job identifier")), responses((status = 200, description = "ACME job logs")))]
pub(super) async fn job_logs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match get_acme_logs(&state, &id, DEFAULT_ACME_LOG_LIMIT, "desc").await {
        Ok(value) => response::ok(Value::Array(value)).into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME job logs");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadJobLogsFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/jobs/{id}/poll", tag = "acme", operation_id = "get_api_admin_acme_jobs__id__poll", params(("id" = String, Path, description = "ACME job identifier")), responses((status = 200, description = "ACME job poll result")))]
pub(super) async fn job_poll(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AcmeLogsQuery>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let job = match get_acme_job(&state, &id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound"));
        }
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME job");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadJobFailed"),
            );
        }
    };
    let limit = normalize_log_limit(query.limit.as_deref());
    let order = if query.order.as_deref() == Some("asc") {
        "asc"
    } else {
        "desc"
    };
    match get_acme_logs(&state, &id, limit, order).await {
        Ok(logs) => response::ok(json!({
            "job": job,
            "logs": logs,
            "analysis": analyze_acme_logs(&job, &logs, &t),
        }))
        .into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME job poll data");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadJobPollFailed"),
            )
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/certs/{domain}", tag = "acme", params(("domain" = String, Path, description = "Certificate domain")), responses((status = 200, description = "ACME certificate")))]
pub(super) async fn cert_info(
    State(state): State<AppState>,
    AxumPath(domain): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match get_certificate_for_domain(&state, &domain).await {
        Ok(Some((primary_domain, _cert, _key, info))) => response::ok(json!({
            "domain": primary_domain,
            "info": info,
        }))
        .into_response(),
        Ok(None) => response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound")),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME certificate info");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadCertificateInfoFailed"),
            )
        }
    }
}

#[utoipa::path(delete, path = "/api/admin/acme/certs/{domain}", tag = "acme", params(("domain" = String, Path, description = "Certificate domain")), responses((status = 200, description = "Deleted ACME certificate")))]
pub(super) async fn delete_cert(
    State(state): State<AppState>,
    AxumPath(domain): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let normalized_domain = normalize_domain_name(&domain);
    if normalized_domain.is_empty() {
        return response::error(
            StatusCode::BAD_REQUEST,
            t.t("server.store.acme.domainRequired"),
        );
    }
    match find_application_by_primary_domain(&state, &normalized_domain).await {
        Ok(Some(application)) => {
            let Some(id) = application.get("id").and_then(Value::as_str) else {
                return response::error(
                    StatusCode::NOT_FOUND,
                    t.t("server.acmeRoutes.certNotFound"),
                );
            };
            match delete_acme_application_certificate_internal(&state, id).await {
                Ok(true) => response::success_empty().into_response(),
                Ok(false) => response::error(
                    StatusCode::NOT_FOUND,
                    t.t("server.acmeRoutes.applicationNotFound"),
                ),
                Err(error) => {
                    tracing::warn!(%error, "failed to delete ACME application certificate");
                    response::error(StatusCode::BAD_REQUEST, error.to_string())
                }
            }
        }
        Ok(None) => {
            if let Err(error) = delete_acme_cert_pair(&state, &normalized_domain).await {
                tracing::warn!(%error, "failed to delete ACME certificate files");
                return response::error(StatusCode::BAD_REQUEST, error.to_string());
            }
            let (removed_count, removed_active) = match ssl::delete_acme_ssl_certificates(
                &state,
                None,
                Some(&normalized_domain),
            )
            .await
            {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(%error, "failed to delete ACME certificate from SSL library");
                    return response::error(StatusCode::BAD_REQUEST, error.to_string());
                }
            };
            if let Err(error) =
                remove_acme_domain_artifacts(&state, std::slice::from_ref(&normalized_domain)).await
            {
                tracing::warn!(%error, "failed to remove ACME certificate files");
            }
            if let Err(error) =
                sync_gateway_if_acme_library_removed(&state, removed_active, removed_count).await
            {
                tracing::warn!(%error, "failed to sync gateway after ACME cert delete");
                return response::error(StatusCode::BAD_REQUEST, error.to_string());
            }
            response::success_empty().into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "failed to resolve ACME certificate domain");
            response::error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

#[utoipa::path(get, path = "/api/admin/acme/certs/{domain}/download", tag = "acme", params(("domain" = String, Path, description = "Certificate domain")), responses((status = 200, description = "ACME certificate archive")))]
pub(super) async fn cert_download(
    State(state): State<AppState>,
    AxumPath(domain): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match get_certificate_for_domain(&state, &domain).await {
        Ok(Some((primary_domain, cert, key, _info))) => {
            match zip_acme_cert_pair(&primary_domain, &cert, &key) {
                Ok(bytes) => {
                    let archive_stem = acme_certificate_archive_stem(&primary_domain);
                    ssl::binary_response(bytes, "application/zip", &format!("{archive_stem}.zip"))
                }
                Err(error) => {
                    tracing::warn!(%error, "failed to create ACME certificate zip");
                    response::error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        acme_route_text(&t, "createCertificateZipFailed"),
                    )
                }
            }
        }
        Ok(None) => response::error(StatusCode::NOT_FOUND, t.t("server.acmeRoutes.notFound")),
        Err(error) => {
            tracing::warn!(%error, "failed to load ACME certificate for download");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                acme_route_text(&t, "loadCertificateFailed"),
            )
        }
    }
}

#[utoipa::path(post, path = "/api/admin/acme/certs/{domain}/deploy", tag = "acme", params(("domain" = String, Path, description = "Certificate domain")), responses((status = 200, description = "Deployed ACME certificate")))]
pub(super) async fn deploy_domain_certificate(
    State(state): State<AppState>,
    AxumPath(domain): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    let normalized_domain = normalize_domain_name(&domain);
    if normalized_domain.is_empty() {
        return response::error(
            StatusCode::BAD_REQUEST,
            t.t("server.store.acme.domainRequired"),
        );
    }

    match find_application_by_primary_domain(&state, &normalized_domain).await {
        Ok(Some(application)) => {
            if get_usable_issued_certificate_for_application(&state, &application)
                .await
                .ok()
                .flatten()
                .is_none()
            {
                return response::error(
                    StatusCode::BAD_REQUEST,
                    t.t("server.acmeRoutes.noMatchingIssuedCertificate"),
                );
            }
            match save_acme_certificate_to_library_by_application(
                &state,
                &application,
                true,
                None,
                &t,
            )
            .await
            {
                Ok(_) => match ssl::sync_ssl_deployment_to_gateway(&state, None).await {
                    Ok(()) => {
                        response::success_message(t.t("server.acmeRoutes.success")).into_response()
                    }
                    Err(error) => {
                        tracing::warn!(%error, "failed to sync gateway after ACME certificate deploy");
                        response::error(StatusCode::BAD_REQUEST, error.to_string())
                    }
                },
                Err(error) => {
                    tracing::warn!(%error, "failed to deploy ACME application certificate");
                    response::error(StatusCode::BAD_REQUEST, error.to_string())
                }
            }
        }
        Ok(None) => {
            let Some((cert, key)) = read_acme_cert_pair(&state, &normalized_domain)
                .await
                .ok()
                .flatten()
            else {
                return acme_false_message(t.t("server.acmeRoutes.certNotFound"));
            };
            if let Err(message) = ssl::validate_ssl_cert_for_response(&cert, &key, &t) {
                return acme_false_message(message);
            }
            let saved = {
                let guard = state.gateway.ssl_update_lock.lock().await;
                ssl::save_acme_certificate_to_library(
                    &state,
                    &guard,
                    None,
                    Some(&normalized_domain),
                    &normalized_domain,
                    None,
                    &cert,
                    &key,
                    true,
                )
                .await
            };
            match saved {
                Ok(_) => match ssl::sync_ssl_deployment_to_gateway(&state, None).await {
                    Ok(()) => {
                        response::success_message(t.t("server.acmeRoutes.success")).into_response()
                    }
                    Err(error) => {
                        tracing::warn!(%error, "failed to sync gateway after ACME domain certificate deploy");
                        response::error(StatusCode::BAD_REQUEST, error.to_string())
                    }
                },
                Err(error) => {
                    tracing::warn!(%error, "failed to deploy ACME domain certificate");
                    response::error(StatusCode::BAD_REQUEST, error.to_string())
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "failed to resolve ACME certificate domain before deploy");
            response::error(StatusCode::BAD_REQUEST, error.to_string())
        }
    }
}

#[utoipa::path(post, path = "/api/admin/acme/applications/{id}/file-output/sync", tag = "acme", params(("id" = String, Path, description = "ACME application identifier")), responses((status = 200, description = "ACME file output status")))]
pub(super) async fn sync_application_file_output(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let t = Translator::from_state(&state).await;
    match find_acme_application(&state, &id).await {
        Ok(None) => {
            return response::error(
                StatusCode::NOT_FOUND,
                t.t("server.acmeRoutes.applicationNotFound"),
            );
        }
        Err(error) => return response::error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        Ok(Some(_)) => {}
    }
    match sync_file_output(&state, &id).await {
        Ok(status) => response::ok(status).into_response(),
        Err(error) => response::error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

// Only the submitted job may activate a new certificate. Never persist this
// instruction in the application used for scheduled renewals.
fn application_for_job(saved: &Value, body: &Value) -> Value {
    let mut application = saved.clone();
    if let Some(expected) = body.get("expectedActiveId").and_then(Value::as_str) {
        application["expectedActiveId"] = json!(expected);
    }
    application
}
