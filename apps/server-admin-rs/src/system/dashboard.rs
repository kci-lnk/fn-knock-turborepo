use std::collections::HashMap;

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::{MissedTickBehavior, interval};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    i18n::Translator,
    response,
    state::AppState,
    store::{TrafficDeltaPoint, TrafficSnapshotRecord},
    time_utils,
};

const MAX_TRAFFIC_CHART_POINTS: usize = 300;

fn dashboard_text(translator: &Translator, key: &str) -> String {
    translator.t(&format!("server.dashboard.{key}"))
}

#[derive(Deserialize)]
struct DashboardStatsQuery {
    #[serde(rename = "rangeSec")]
    range_sec: Option<String>,
    #[serde(rename = "userId")]
    user_id: Option<String>,
    host: Option<String>,
    stream: Option<String>,
}

#[derive(Deserialize)]
struct ActiveIpsQuery {
    host: Option<String>,
}

#[derive(Deserialize)]
struct StreamActiveIpsQuery {
    stream: Option<String>,
}

pub fn dashboard_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(stats))
        .routes(routes!(realtime))
        .routes(routes!(active_ips))
        .routes(routes!(online_ips))
        .routes(routes!(stream_active_ips))
        .routes(routes!(get_dashboard_display, update_dashboard_display))
}

pub fn start_traffic_tasks(state: AppState) {
    state.spawn_background("traffic-collector", run_traffic_collect_loop(state.clone()));
}

#[utoipa::path(
    get,
    path = "/api/admin/dashboard/stats",
    tag = "dashboard",
    operation_id = "get_api_admin_dashboard_stats",
    responses((status = 200, description = "Dashboard traffic statistics"))
)]
async fn stats(
    State(state): State<AppState>,
    Query(query): Query<DashboardStatsQuery>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    let user_id = dashboard_user_id(query.user_id.as_deref(), &state.settings.traffic_user_id);
    let host = normalize_traffic_host(query.host.as_deref().unwrap_or(""));
    let stream = normalize_stream_traffic_key(query.stream.as_deref().unwrap_or(""));
    let range_sec = crate::node_compat::parse_i64_or(query.range_sec.as_deref(), 3600)
        .clamp(60, 30 * 24 * 3600);
    let now_sec = now_unix_seconds();
    let from_sec = now_sec - range_sec;
    let error_history_from_sec = from_sec.min(now_sec - 7 * 24 * 3600);
    let host_ref = (!host.is_empty()).then_some(host.as_str());
    let stream_ref = (!stream.is_empty()).then_some(stream.as_str());

    let result = tokio::try_join!(
        state
            .storage
            .store
            .list_traffic_window(&user_id, "in", from_sec, now_sec, host_ref, stream_ref),
        state
            .storage
            .store
            .list_traffic_window(&user_id, "out", from_sec, now_sec, host_ref, stream_ref),
        state.storage.store.list_error5xx_points(
            &user_id,
            error_history_from_sec,
            now_sec,
            host_ref,
            stream_ref
        )
    );

    let ((prev_in, in_points), (prev_out, out_points), err5xx_points) = match result {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to load dashboard traffic metrics");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                dashboard_text(&translator, "statsLoadFailed"),
            );
        }
    };

    let current = fetch_traffic_stats(&state).await.ok().and_then(|value| {
        if host.is_empty() && stream.is_empty() {
            return Some(value);
        }
        if !host.is_empty() {
            return value
                .get("by_host")
                .and_then(Value::as_array)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| normalize_traffic_host_value(item.get("host")) == host)
                        .cloned()
                });
        }
        value
            .get("by_stream")
            .and_then(Value::as_array)
            .and_then(|items| {
                items.iter().find(|item| {
                    item.get("key")
                        .and_then(Value::as_str)
                        .map(normalize_stream_traffic_key)
                        .is_some_and(|key| key == stream)
                })
            })
            .cloned()
    });

    let traffic_echarts = json!({
        "tooltip": { "trigger": "axis" },
        "legend": { "data": [
            dashboard_text(&translator, "inbound"),
            dashboard_text(&translator, "outbound"),
        ] },
        "xAxis": { "type": "time" },
        "yAxis": { "type": "value" },
        "series": [
            {
                "name": dashboard_text(&translator, "inbound"),
                "type": "line",
                "showSymbol": false,
                "data": points_to_bps_data(&in_points, range_sec, prev_in)
            },
            {
                "name": dashboard_text(&translator, "outbound"),
                "type": "line",
                "showSymbol": false,
                "data": points_to_bps_data(&out_points, range_sec, prev_out)
            }
        ]
    });

    response::ok(json!({
        "rangeSec": range_sec,
        "now": {
            "online": current.as_ref().and_then(|value| value.get("active_conns")).map(normalize_i64_or_zero),
            "error5xxTotal": current.as_ref().and_then(|value| value.get("error_5xx")).map(normalize_f64_or_zero)
        },
        "totals": {
            "inBytes": sum_points(&in_points),
            "outBytes": sum_points(&out_points),
            "error5xx": sum_points_since(&err5xx_points, from_sec)
        },
        "errors": {
            "error5xx1d": sum_points_since(&err5xx_points, now_sec - 24 * 3600),
            "error5xx1w": sum_points_since(&err5xx_points, now_sec - 7 * 24 * 3600)
        },
        "traffic": {
            "echarts": traffic_echarts
        }
    }))
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/admin/dashboard/realtime",
    tag = "dashboard",
    operation_id = "get_api_admin_dashboard_realtime",
    responses((status = 200, description = "Current dashboard traffic snapshot"))
)]
async fn realtime(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    match build_realtime_payload(&state).await {
        Ok(Some(payload)) => response::ok(payload).into_response(),
        Ok(None) => response::error(
            StatusCode::BAD_GATEWAY,
            dashboard_text(&translator, "upstreamUnavailable"),
        ),
        Err(error) => {
            tracing::warn!(%error, "failed to read realtime traffic stats");
            response::error(
                StatusCode::BAD_GATEWAY,
                dashboard_text(&translator, "upstreamUnavailable"),
            )
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/admin/dashboard/online-ips",
    tag = "dashboard",
    operation_id = "get_api_admin_dashboard_online_ips",
    responses((status = 200, description = "Snapshot of recently active authenticated identities grouped by IP"))
)]
async fn online_ips(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    match state.gateway.client.get_online_ips().await {
        Ok(snapshot) => response::ok(online_ips_payload(snapshot)).into_response(),
        Err(error) => {
            let (status, message_key) = online_ips_error(error.code());
            tracing::warn!(%error, "failed to read online IP snapshot");
            response::error(status, dashboard_text(&translator, message_key))
        }
    }
}

fn online_ips_error(code: tonic::Code) -> (StatusCode, &'static str) {
    if code == tonic::Code::Unimplemented {
        (StatusCode::NOT_IMPLEMENTED, "onlineIpsUnsupported")
    } else {
        (StatusCode::BAD_GATEWAY, "upstreamUnavailable")
    }
}

fn online_ips_payload(snapshot: crate::grpc_proto::OnlineIpsStats) -> Value {
    json!({
        "items": snapshot.items.into_iter().map(|item| json!({
            "ip": item.ip,
            "last_seen_at": item.last_seen_at,
            "identity_count": item.identity_count,
            "devices": item.devices.into_iter().map(|device| json!({
                "type": device.r#type,
                "count": device.count,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "online_count": snapshot.online_count,
        "window_seconds": snapshot.window_seconds,
        "timestamp": snapshot.timestamp,
    })
}

#[utoipa::path(
    get,
    path = "/api/admin/dashboard/active-ips",
    tag = "dashboard",
    operation_id = "get_api_admin_dashboard_active_ips",
    responses((status = 200, description = "Active client addresses for one host"))
)]
async fn active_ips(
    State(state): State<AppState>,
    Query(query): Query<ActiveIpsQuery>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    let host = normalize_traffic_host(query.host.as_deref().unwrap_or(""));
    if host.is_empty() {
        return response::error(
            StatusCode::BAD_REQUEST,
            dashboard_text(&translator, "hostRequired"),
        );
    }

    let (status, envelope) = match state.gateway.client.get_host_active_ips(host.clone()).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "failed to read active IP stats from Go backend");
            return response::error(
                StatusCode::BAD_GATEWAY,
                dashboard_text(&translator, "upstreamUnavailable"),
            );
        }
    };

    if status.as_u16() == 404 || envelope_code(&envelope) == Some(404) {
        return response::ok(json!({
            "host": host,
            "window_seconds": 120,
            "items": [],
            "timestamp": time_utils::now_ms()
        }))
        .into_response();
    }

    if !status.is_success()
        || !envelope
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        let code = envelope_code(&envelope)
            .filter(|code| (400..=599).contains(code))
            .unwrap_or(502);
        let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
        let message = envelope
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| dashboard_text(&translator, "upstreamUnavailable"));
        return response::error(status, message);
    }

    let data = envelope.get("data").cloned().unwrap_or_else(|| json!({}));
    let mut items = data
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(normalize_active_ip_item)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    items.sort_by(|left, right| {
        let left_seen = left
            .get("last_seen_at")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let right_seen = right
            .get("last_seen_at")
            .and_then(Value::as_str)
            .unwrap_or_default();
        right_seen.cmp(left_seen).then_with(|| {
            left.get("ip")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .cmp(right.get("ip").and_then(Value::as_str).unwrap_or_default())
        })
    });

    let response_host = {
        let normalized = normalize_traffic_host_value(data.get("host"));
        if normalized.is_empty() {
            host
        } else {
            normalized
        }
    };

    response::ok(json!({
        "host": response_host,
        "window_seconds": normalize_active_ip_window_seconds(data.get("window_seconds")),
        "items": items,
        "timestamp": time_utils::now_ms()
    }))
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/admin/dashboard/stream-active-ips",
    tag = "dashboard",
    operation_id = "get_api_admin_dashboard_stream_active_ips",
    responses((status = 200, description = "Active client addresses for one TCP or UDP mapping"))
)]
async fn stream_active_ips(
    State(state): State<AppState>,
    Query(query): Query<StreamActiveIpsQuery>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    let Some((protocol, listen_port, key)) =
        parse_stream_traffic_key(query.stream.as_deref().unwrap_or(""))
    else {
        return response::error(
            StatusCode::BAD_REQUEST,
            dashboard_text(&translator, "streamRequired"),
        );
    };

    let (status, envelope) = match state
        .gateway
        .client
        .get_stream_active_ips(protocol.clone(), listen_port)
        .await
    {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, %key, "failed to read stream active IP stats from Go backend");
            return response::error(
                StatusCode::BAD_GATEWAY,
                dashboard_text(&translator, "upstreamUnavailable"),
            );
        }
    };

    if status.as_u16() == 404 || envelope_code(&envelope) == Some(404) {
        return response::ok(json!({
            "protocol": protocol,
            "listen_port": listen_port,
            "key": key,
            "window_seconds": 120,
            "items": [],
            "timestamp": time_utils::now_ms()
        }))
        .into_response();
    }

    if !status.is_success()
        || !envelope
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        let code = envelope_code(&envelope)
            .filter(|code| (400..=599).contains(code))
            .unwrap_or(502);
        let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
        let message = envelope
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| dashboard_text(&translator, "upstreamUnavailable"));
        return response::error(status, message);
    }

    let data = envelope.get("data").cloned().unwrap_or_else(|| json!({}));
    let mut items = data
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(normalize_active_ip_item)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    items.sort_by(|left, right| {
        let left_seen = left
            .get("last_seen_at")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let right_seen = right
            .get("last_seen_at")
            .and_then(Value::as_str)
            .unwrap_or_default();
        right_seen.cmp(left_seen).then_with(|| {
            left.get("ip")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .cmp(right.get("ip").and_then(Value::as_str).unwrap_or_default())
        })
    });

    response::ok(json!({
        "protocol": protocol,
        "listen_port": listen_port,
        "key": key,
        "window_seconds": normalize_active_ip_window_seconds(data.get("window_seconds")),
        "items": items,
        "timestamp": time_utils::now_ms()
    }))
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/admin/config/dashboard_display",
    tag = "config",
    operation_id = "get_api_admin_config_dashboard_display",
    responses((status = 200, description = "Dashboard display configuration"))
)]
async fn get_dashboard_display(State(state): State<AppState>) -> Response {
    let translator = Translator::from_state(&state).await;
    match state.storage.store.get_config().await {
        Ok(config) => response::ok(normalize_dashboard_display(config.get("dashboard_display")))
            .into_response(),
        Err(error) => {
            tracing::warn!(%error, "failed to load dashboard display config");
            response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                dashboard_text(&translator, "configLoadFailed"),
            )
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/admin/config/dashboard_display",
    tag = "config",
    operation_id = "post_api_admin_config_dashboard_display",
    responses((status = 200, description = "Updated dashboard display configuration"))
)]
async fn update_dashboard_display(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let translator = Translator::from_state(&state).await;
    let config = match state
        .storage
        .store
        .merge_config_object_fields("dashboard_display", dashboard_display_update_fields(&body))
        .await
    {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(%error, "failed to save dashboard display config");
            return response::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                dashboard_text(&translator, "displayConfigSaveFailed"),
            );
        }
    };
    let next = normalize_dashboard_display(config.get("dashboard_display"));

    response::ok(next).into_response()
}

async fn run_traffic_collect_loop(state: AppState) {
    let mut ticker = interval(state.settings.traffic_collect_interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticker.tick().await;
    let mut last_observed = None;
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => break,
            _ = ticker.tick() => {}
        }
        tokio::select! {
            _ = state.shutdown.cancelled() => break,
            result = collect_traffic_once(&state, &mut last_observed) => {
                if let Err(error) = result {
                    tracing::warn!(%error, "traffic collect task failed");
                }
            }
        }
    }
}

async fn collect_traffic_once(
    state: &AppState,
    last_observed: &mut Option<Vec<TrafficSnapshotRecord>>,
) -> anyhow::Result<()> {
    let operation = state
        .storage
        .store
        .diagnostics()
        .scope("task", "traffic.collect");
    let mut rows = None;
    let result = collect_traffic_once_inner(state, last_observed, &mut rows).await;
    operation.finish(result.is_ok(), rows);
    result
}

async fn collect_traffic_once_inner(
    state: &AppState,
    last_observed: &mut Option<Vec<TrafficSnapshotRecord>>,
    rows: &mut Option<u64>,
) -> anyhow::Result<()> {
    let snapshot = fetch_traffic_stats(state).await?;
    let records = build_snapshot_records(&snapshot);
    *rows = Some(records.len() as u64);
    let Some(previous) = last_observed.as_ref() else {
        *last_observed = Some(records);
        return Ok(());
    };
    if previous == &records {
        return Ok(());
    }

    let acquired = state
        .storage
        .store
        .set_lock_if_not_exists(
            "traffic-collect",
            state.settings.traffic_collect_lock_ttl_seconds,
        )
        .await?;
    if !acquired {
        return Ok(());
    }

    state
        .storage
        .store
        .record_traffic_snapshot(
            &state.settings.traffic_user_id,
            &records,
            now_unix_seconds(),
            state.settings.traffic_keep_seconds,
        )
        .await?;
    *last_observed = Some(records);
    if let Err(error) = state
        .storage
        .store
        .cleanup_traffic_metrics(state.settings.traffic_keep_seconds)
        .await
    {
        // The counters are already durable. Cleanup is opportunistic and must
        // not make the same snapshot look new on every subsequent sample.
        tracing::warn!(%error, "traffic metric cleanup failed after snapshot write");
    }
    Ok(())
}

async fn build_realtime_payload(state: &AppState) -> anyhow::Result<Option<Value>> {
    let data = fetch_traffic_stats(state).await?;
    Ok(Some(json!({
        "total_in": normalize_f64_or_zero(data.get("total_in").unwrap_or(&Value::Null)),
        "total_out": normalize_f64_or_zero(data.get("total_out").unwrap_or(&Value::Null)),
        "active_conns": normalize_i64_or_zero(data.get("active_conns").unwrap_or(&Value::Null)),
        "error_5xx": normalize_f64_or_zero(data.get("error_5xx").unwrap_or(&Value::Null)),
        "by_host": data.get("by_host")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(normalize_host_traffic_item).collect::<Vec<_>>())
            .unwrap_or_default(),
        "by_stream": data.get("by_stream")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(normalize_stream_traffic_item).collect::<Vec<_>>())
            .unwrap_or_default(),
        "timestamp": time_utils::now_ms()
    })))
}

async fn fetch_traffic_stats(state: &AppState) -> anyhow::Result<Value> {
    let (status, envelope) = state.gateway.client.get_traffic_stats().await?;
    if status.as_u16() == 404 || envelope_code(&envelope) == Some(404) {
        return Ok(default_traffic_snapshot());
    }
    if !status.is_success() {
        anyhow::bail!("go traffic endpoint returned HTTP {status}");
    }
    if !envelope
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        anyhow::bail!(
            "go traffic endpoint failed: {}",
            envelope
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        );
    }
    envelope
        .get("data")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("go traffic endpoint returned no data"))
}

fn default_traffic_snapshot() -> Value {
    json!({
        "total_in": 0,
        "total_out": 0,
        "active_conns": 0,
        "error_5xx": 0,
        "by_host": [],
        "by_stream": []
    })
}

fn build_snapshot_records(snapshot: &Value) -> Vec<TrafficSnapshotRecord> {
    let mut records = vec![TrafficSnapshotRecord {
        host: None,
        stream: None,
        total_in: normalize_f64_or_zero(snapshot.get("total_in").unwrap_or(&Value::Null)),
        total_out: normalize_f64_or_zero(snapshot.get("total_out").unwrap_or(&Value::Null)),
        error_5xx: normalize_f64_or_zero(snapshot.get("error_5xx").unwrap_or(&Value::Null)),
    }];

    let mut by_host = HashMap::<String, TrafficSnapshotRecord>::new();
    for item in snapshot
        .get("by_host")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let host = normalize_traffic_host_value(item.get("host"));
        if host.is_empty() {
            continue;
        }
        by_host.insert(
            host.clone(),
            TrafficSnapshotRecord {
                host: Some(host),
                stream: None,
                total_in: normalize_f64_or_zero(item.get("total_in").unwrap_or(&Value::Null)),
                total_out: normalize_f64_or_zero(item.get("total_out").unwrap_or(&Value::Null)),
                error_5xx: normalize_f64_or_zero(item.get("error_5xx").unwrap_or(&Value::Null)),
            },
        );
    }
    records.extend(by_host.into_values());

    let mut by_stream = HashMap::<String, TrafficSnapshotRecord>::new();
    for item in snapshot
        .get("by_stream")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let key = normalize_stream_traffic_key_value(item.get("key"));
        if key.is_empty() {
            continue;
        }
        by_stream.insert(
            key.clone(),
            TrafficSnapshotRecord {
                host: None,
                stream: Some(key),
                total_in: normalize_f64_or_zero(item.get("total_in").unwrap_or(&Value::Null)),
                total_out: normalize_f64_or_zero(item.get("total_out").unwrap_or(&Value::Null)),
                error_5xx: normalize_f64_or_zero(item.get("error_5xx").unwrap_or(&Value::Null)),
            },
        );
    }
    records.extend(by_stream.into_values());
    records.sort_by(|left, right| (&left.host, &left.stream).cmp(&(&right.host, &right.stream)));
    records
}

fn normalize_host_traffic_item(item: &Value) -> Option<Value> {
    let host = normalize_traffic_host_value(item.get("host"));
    if host.is_empty() {
        return None;
    }
    Some(json!({
        "host": host,
        "total_in": normalize_f64_or_zero(item.get("total_in").unwrap_or(&Value::Null)),
        "total_out": normalize_f64_or_zero(item.get("total_out").unwrap_or(&Value::Null)),
        "error_5xx": normalize_f64_or_zero(item.get("error_5xx").unwrap_or(&Value::Null)),
        "active_ip_count": normalize_active_ip_count(item.get("active_ip_count"))
    }))
}

fn normalize_stream_traffic_key(value: &str) -> String {
    value.trim().to_string()
}

fn parse_stream_traffic_key(value: &str) -> Option<(String, i32, String)> {
    let (protocol, port) = value.trim().split_once('/')?;
    let protocol = protocol.trim().to_ascii_lowercase();
    if protocol != "tcp" && protocol != "udp" {
        return None;
    }
    let listen_port = port.trim().parse::<i32>().ok()?;
    if !(1..=65535).contains(&listen_port) {
        return None;
    }
    let key = format!("{protocol}/{listen_port}");
    Some((protocol, listen_port, key))
}

fn normalize_stream_traffic_key_value(value: Option<&Value>) -> String {
    normalize_stream_traffic_key(js_string_nullish_empty(value).as_str())
}

fn normalize_stream_traffic_item(item: &Value) -> Option<Value> {
    let key = normalize_stream_traffic_key_value(item.get("key"));
    if key.is_empty() {
        return None;
    }
    Some(json!({
        "protocol": js_string_nullish_empty(item.get("protocol")),
        "listen_port": normalize_i64_or_zero(item.get("listen_port").unwrap_or(&Value::Null)),
        "key": key,
        "total_in": normalize_f64_or_zero(item.get("total_in").unwrap_or(&Value::Null)),
        "total_out": normalize_f64_or_zero(item.get("total_out").unwrap_or(&Value::Null)),
        "error_5xx": normalize_f64_or_zero(item.get("error_5xx").unwrap_or(&Value::Null)),
        "active_conns": normalize_i64_or_zero(item.get("active_conns").unwrap_or(&Value::Null)),
        "active_ip_count": normalize_active_ip_count(item.get("active_ip_count"))
    }))
}

fn normalize_active_ip_item(item: &Value) -> Option<Value> {
    let ip = js_string_nullish_empty(item.get("ip")).trim().to_string();
    let last_seen_at = to_iso_string_safe(item.get("last_seen_at"));
    if ip.is_empty() || last_seen_at.is_empty() {
        return None;
    }
    Some(json!({
        "ip": ip,
        "last_seen_at": last_seen_at,
        "active_conns": normalize_active_ip_count(item.get("active_conns"))
    }))
}

fn points_to_bps_data(
    points: &[TrafficDeltaPoint],
    range_sec: i64,
    previous_ts: Option<i64>,
) -> Vec<Value> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut sorted = points.to_vec();
    sorted.sort_by_key(|point| point.ts);

    if sorted.len() <= MAX_TRAFFIC_CHART_POINTS {
        // A delta without a preceding sample has no measurable duration.
        let mut last_ts = previous_ts;
        return sorted
            .into_iter()
            .filter_map(|point| {
                let previous = last_ts.replace(point.ts)?;
                let dt = point.ts.checked_sub(previous)?;
                (dt > 0).then(|| json!([point.ts * 1000, round3(point.delta / dt as f64)]))
            })
            .collect();
    }

    let bucket_sec = ((range_sec + MAX_TRAFFIC_CHART_POINTS as i64 - 1)
        / MAX_TRAFFIC_CHART_POINTS as i64)
        .max(1);
    let mut result = Vec::new();
    let mut current_bucket_ts = (sorted[0].ts / bucket_sec) * bucket_sec;
    let mut current_bucket_delta = 0.0;
    let mut has_data = false;

    for point in sorted {
        let bucket = (point.ts / bucket_sec) * bucket_sec;
        if bucket != current_bucket_ts {
            if has_data {
                result.push(json!([
                    current_bucket_ts * 1000,
                    round3(current_bucket_delta / bucket_sec as f64)
                ]));
            }
            current_bucket_ts = bucket;
            current_bucket_delta = 0.0;
            has_data = true;
        } else {
            has_data = true;
        }
        current_bucket_delta += point.delta;
    }

    if has_data {
        result.push(json!([
            current_bucket_ts * 1000,
            round3(current_bucket_delta / bucket_sec as f64)
        ]));
    }

    result
}

pub fn normalize_traffic_host(value: &str) -> String {
    let mut host = value.trim().to_lowercase();
    if host.is_empty() {
        return String::new();
    }

    if let Some(index) = host.find("://") {
        let scheme = &host[..index];
        if !scheme.is_empty()
            && scheme
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
            && scheme
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
        {
            host = host[index + 3..].to_string();
        }
    }
    if let Some((prefix, _)) = host.split_once('/') {
        host = prefix.to_string();
    }
    host = host.trim_end_matches('.').to_string();
    if host.is_empty() {
        return String::new();
    }

    if host.starts_with('[') {
        if let Some(end) = host.find(']') {
            return host[..=end].to_string();
        }
        return host;
    }

    if let Some(last_colon) = host.rfind(':')
        && host[..last_colon].find(':').is_none()
    {
        let possible_port = &host[last_colon + 1..];
        if possible_port.chars().all(|ch| ch.is_ascii_digit()) {
            host.truncate(last_colon);
        }
    }

    host.trim().to_string()
}

fn normalize_date_time_display_mode(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("full") => "full",
        _ => "human_friendly",
    }
}

pub(crate) fn allow_iframe_embedding(display: Option<&Value>) -> bool {
    display
        .and_then(|value| value.get("allow_iframe_embedding"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn normalize_dashboard_display(value: Option<&Value>) -> Value {
    json!({
        "sidebar_collapsed": value
            .and_then(|value| value.get("sidebar_collapsed"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "show_entry_status_module": value
            .and_then(|value| value.get("show_entry_status_module"))
            .and_then(Value::as_bool)
            .unwrap_or(true),
        "show_console_app_list": value
            .and_then(|value| value.get("show_console_app_list"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "date_time_display_mode": normalize_date_time_display_mode(
            value.and_then(|value| value.get("date_time_display_mode"))
        ),
        "allow_iframe_embedding": allow_iframe_embedding(value),
        "sidebar_menu_order": normalize_sidebar_menu_order(
            value.and_then(|value| value.get("sidebar_menu_order"))
        )
    })
}

fn dashboard_display_update_fields(body: &Value) -> Map<String, Value> {
    let mut fields = Map::new();
    if let Some(collapsed) = body.get("sidebar_collapsed").and_then(Value::as_bool) {
        fields.insert("sidebar_collapsed".to_string(), Value::Bool(collapsed));
    }
    if let Some(show) = body
        .get("show_entry_status_module")
        .and_then(Value::as_bool)
    {
        fields.insert("show_entry_status_module".to_string(), Value::Bool(show));
    }
    if let Some(show) = body.get("show_console_app_list").and_then(Value::as_bool) {
        fields.insert("show_console_app_list".to_string(), Value::Bool(show));
    }
    if let Some(allow) = body.get("allow_iframe_embedding").and_then(Value::as_bool) {
        fields.insert("allow_iframe_embedding".to_string(), Value::Bool(allow));
    }
    if body.get("sidebar_menu_order").is_some_and(Value::is_array) {
        fields.insert(
            "sidebar_menu_order".to_string(),
            normalize_sidebar_menu_order(body.get("sidebar_menu_order")),
        );
    }
    if body.get("date_time_display_mode").is_some() {
        fields.insert(
            "date_time_display_mode".to_string(),
            json!(normalize_date_time_display_mode(
                body.get("date_time_display_mode")
            )),
        );
    }
    fields
}

pub(crate) const DEFAULT_SIDEBAR_MENU_ORDER: &[&str] = &[
    "dashboard",
    "route_mapping",
    "tunnel",
    "sessions",
    "ssl_certificate",
    "ddns",
    "wol",
    "auth",
    "ssh_security",
    "events",
    "gateway_request_logs",
    "web_terminal",
    "system_settings",
];

fn normalize_sidebar_menu_order(value: Option<&Value>) -> Value {
    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::new();

    if let Some(items) = value.and_then(Value::as_array) {
        for item in items {
            let Some(id) = item.as_str() else {
                continue;
            };
            if DEFAULT_SIDEBAR_MENU_ORDER.contains(&id) && seen.insert(id) {
                normalized.push(Value::String(id.to_string()));
            }
        }
    }

    for id in DEFAULT_SIDEBAR_MENU_ORDER {
        if seen.insert(id) {
            normalized.push(Value::String((*id).to_string()));
        }
    }

    Value::Array(normalized)
}

fn envelope_code(envelope: &Value) -> Option<u16> {
    envelope
        .get("code")
        .and_then(Value::as_u64)
        .and_then(|code| u16::try_from(code).ok())
}

fn normalize_f64_or_zero(value: &Value) -> f64 {
    let number = js_number_with_nullish_fallback(Some(value), 0.0);
    if number.is_finite() && number > 0.0 {
        number
    } else {
        0.0
    }
}

fn normalize_i64_or_zero(value: &Value) -> i64 {
    let number = value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|value| i64::try_from(value).ok()))
        .or_else(|| value.as_f64().map(|value| value.floor() as i64))
        .or_else(|| value.as_str().and_then(|value| value.parse::<i64>().ok()))
        .unwrap_or(0);
    number.max(0)
}

fn normalize_active_ip_window_seconds(value: Option<&Value>) -> i64 {
    let seconds = js_number_with_nullish_fallback(value, 120.0);
    if !seconds.is_finite() {
        return 120;
    }
    (seconds.floor() as i64).max(1)
}

fn to_iso_string_safe(value: Option<&Value>) -> String {
    let raw = value.and_then(Value::as_str).unwrap_or("").trim();
    if raw.is_empty() {
        return String::new();
    }
    OffsetDateTime::parse(raw, &Rfc3339)
        .ok()
        .and_then(|value| value.format(&Rfc3339).ok())
        .unwrap_or_default()
}

fn dashboard_user_id(query_user_id: Option<&str>, default_user_id: &str) -> String {
    query_user_id
        .filter(|value| !value.is_empty())
        .unwrap_or(default_user_id)
        .to_string()
}

fn normalize_traffic_host_value(value: Option<&Value>) -> String {
    normalize_traffic_host(&js_string_nullish_empty(value))
}

fn normalize_active_ip_count(value: Option<&Value>) -> i64 {
    let count = js_number_with_nullish_fallback(value, 0.0);
    if !count.is_finite() || count < 0.0 {
        return 0;
    }
    count.floor() as i64
}

fn js_number_with_nullish_fallback(value: Option<&Value>, fallback: f64) -> f64 {
    match value {
        None | Some(Value::Null) => fallback,
        Some(Value::Bool(value)) => {
            if *value {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(value)) => value.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Array(values)) => js_array_number(values),
        Some(Value::Object(_)) => f64::NAN,
    }
}

fn js_array_number(values: &[Value]) -> f64 {
    match values {
        [] => 0.0,
        [value] => {
            let text = js_string_for_array_item(value);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

fn js_string_nullish_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(js_string_for_array_item)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn js_string_for_array_item(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        value => js_string(value),
    }
}

fn now_unix_seconds() -> i64 {
    time_utils::now_ms() / 1000
}

fn sum_points(points: &[TrafficDeltaPoint]) -> f64 {
    points.iter().map(|point| point.delta).sum()
}

fn sum_points_since(points: &[TrafficDeltaPoint], from_sec: i64) -> f64 {
    points
        .iter()
        .filter(|point| point.ts >= from_sec)
        .map(|point| point.delta)
        .sum()
}

fn round3(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {

    #[test]
    fn online_ip_snapshot_preserves_unknown_bucket_and_gateway_timestamp() {
        let payload = super::online_ips_payload(crate::grpc_proto::OnlineIpsStats {
            items: vec![crate::grpc_proto::OnlineIpStats {
                ip: String::new(),
                last_seen_at: "2026-09-14T00:00:00Z".into(),
                identity_count: 2,
                devices: vec![crate::grpc_proto::OnlineDeviceStats {
                    r#type: "windows".into(),
                    count: 2,
                }],
            }],
            online_count: 2,
            window_seconds: 120,
            timestamp: 1234,
        });
        assert_eq!(payload["items"][0]["ip"], "");
        assert_eq!(payload["items"][0]["identity_count"], 2);
        assert_eq!(
            payload["items"][0]["devices"],
            serde_json::json!([{ "type": "windows", "count": 2 }])
        );
        assert_eq!(payload["online_count"], 2);
        assert_eq!(payload["timestamp"], 1234);
        assert_eq!(
            super::online_ips_payload(Default::default())["items"],
            serde_json::json!([])
        );
    }

    #[test]
    fn online_ip_legacy_gateway_has_no_devices() {
        let payload = super::online_ips_payload(crate::grpc_proto::OnlineIpsStats {
            items: vec![crate::grpc_proto::OnlineIpStats {
                identity_count: 1,
                ..Default::default()
            }],
            ..Default::default()
        });
        assert_eq!(payload["items"][0]["devices"], serde_json::json!([]));
    }

    #[test]
    fn online_ip_errors_do_not_disguise_unsupported_or_unavailable_gateway_as_empty() {
        assert_eq!(
            super::online_ips_error(tonic::Code::Unimplemented),
            (
                axum::http::StatusCode::NOT_IMPLEMENTED,
                "onlineIpsUnsupported"
            )
        );
        assert_eq!(
            super::online_ips_error(tonic::Code::Unavailable),
            (axum::http::StatusCode::BAD_GATEWAY, "upstreamUnavailable")
        );
    }
    use super::*;

    #[test]
    fn normalizes_sidebar_menu_order_for_legacy_and_malformed_config() {
        assert_eq!(
            normalize_dashboard_display(Some(&json!({
                "show_entry_status_module": false
            }))),
            json!({
                "sidebar_collapsed": false,
                "show_entry_status_module": false,
                "show_console_app_list": false,
                "date_time_display_mode": "human_friendly",
                "allow_iframe_embedding": false,
                "sidebar_menu_order": DEFAULT_SIDEBAR_MENU_ORDER
            })
        );

        assert_eq!(
            normalize_dashboard_display(Some(&json!({
                "date_time_display_mode": "full"
            })))
            .get("date_time_display_mode"),
            Some(&json!("full"))
        );
        assert_eq!(
            normalize_dashboard_display(Some(&json!({
                "date_time_display_mode": "invalid"
            })))
            .get("date_time_display_mode"),
            Some(&json!("human_friendly"))
        );
        assert_eq!(
            normalize_dashboard_display(Some(&json!({
                "show_console_app_list": "true"
            })))
            .get("show_console_app_list"),
            Some(&json!(false))
        );

        let normalized = normalize_sidebar_menu_order(Some(&json!([
            "events",
            "events",
            "ip_whitelist",
            "protocol_mapping",
            "waf_logs",
            "unknown",
            42,
            "dashboard"
        ])));
        let items = normalized.as_array().expect("normalized menu order");
        assert_eq!(items.first(), Some(&json!("events")));
        assert_eq!(items.get(1), Some(&json!("dashboard")));
        assert_eq!(items.len(), DEFAULT_SIDEBAR_MENU_ORDER.len());
        assert!(!items.iter().any(|item| item == "ip_whitelist"));
        assert!(!items.iter().any(|item| item == "protocol_mapping"));
        assert!(!items.iter().any(|item| item == "waf_logs"));
        assert_eq!(
            items
                .iter()
                .filter(|item| item.as_str() == Some("events"))
                .count(),
            1
        );
    }

    #[test]
    fn sidebar_collapse_defaults_to_expanded_and_requires_a_boolean() {
        assert_eq!(
            normalize_dashboard_display(None)["sidebar_collapsed"],
            json!(false)
        );
        for invalid in [Value::Null, json!("true"), json!(1)] {
            assert_eq!(
                normalize_dashboard_display(Some(&json!({ "sidebar_collapsed": invalid })))["sidebar_collapsed"],
                json!(false)
            );
            assert!(
                dashboard_display_update_fields(&json!({ "sidebar_collapsed": invalid }))
                    .is_empty()
            );
        }
        for collapsed in [true, false] {
            let update =
                dashboard_display_update_fields(&json!({ "sidebar_collapsed": collapsed }));
            assert_eq!(update.len(), 1);
            assert_eq!(update["sidebar_collapsed"], json!(collapsed));
            assert_eq!(
                normalize_dashboard_display(Some(&json!({ "sidebar_collapsed": collapsed })))["sidebar_collapsed"],
                json!(collapsed)
            );
        }
    }

    #[test]
    fn dashboard_display_partial_updates_only_write_submitted_fields() {
        let show_update =
            dashboard_display_update_fields(&json!({ "show_entry_status_module": true }));
        assert_eq!(show_update.len(), 1);
        assert_eq!(show_update["show_entry_status_module"], json!(true));

        let app_list_update =
            dashboard_display_update_fields(&json!({ "show_console_app_list": true }));
        assert_eq!(app_list_update.len(), 1);
        assert_eq!(app_list_update["show_console_app_list"], json!(true));
        assert!(
            dashboard_display_update_fields(&json!({ "show_console_app_list": "true" })).is_empty()
        );

        let order_update = dashboard_display_update_fields(
            &json!({ "sidebar_menu_order": ["events", "dashboard"] }),
        );
        assert_eq!(order_update.len(), 1);
        assert_eq!(order_update["sidebar_menu_order"][0], json!("events"));
        assert_eq!(order_update["sidebar_menu_order"][1], json!("dashboard"));
        assert_eq!(
            order_update["sidebar_menu_order"].as_array().map(Vec::len),
            Some(DEFAULT_SIDEBAR_MENU_ORDER.len())
        );

        let mode_update =
            dashboard_display_update_fields(&json!({ "date_time_display_mode": "full" }));
        assert_eq!(mode_update.len(), 1);
        assert_eq!(mode_update["date_time_display_mode"], json!("full"));

        let invalid_mode_update =
            dashboard_display_update_fields(&json!({ "date_time_display_mode": "not-supported" }));
        assert_eq!(invalid_mode_update.len(), 1);
        assert_eq!(
            invalid_mode_update["date_time_display_mode"],
            json!("human_friendly")
        );
    }

    #[test]
    fn normalizes_traffic_hosts_like_node_dashboard() {
        assert_eq!(
            normalize_traffic_host("HTTPS://Example.COM:443/path?q=1."),
            "example.com"
        );
        assert_eq!(
            normalize_traffic_host("[2001:db8::1]:8443"),
            "[2001:db8::1]"
        );
        assert_eq!(normalize_traffic_host("example.com."), "example.com");
        assert_eq!(normalize_traffic_host(""), "");
    }

    #[test]
    fn traffic_rates_use_the_actual_interval_across_window_boundaries() {
        let points = [
            TrafficDeltaPoint {
                ts: 120,
                delta: 12_288.0,
            },
            TrafficDeltaPoint {
                ts: 150,
                delta: 3072.0,
            },
        ];
        let rates = points_to_bps_data(&points, 900, Some(60));
        assert_eq!(
            rates,
            vec![json!([120_000, 204.8]), json!([150_000, 102.4])]
        );
        assert_eq!(points_to_bps_data(&points[1..], 60, Some(120)), rates[1..]);
        assert_eq!(points_to_bps_data(&points, 900, None), rates[1..]);
        assert!(points_to_bps_data(&points[..1], 900, None).is_empty());
        assert_eq!(sum_points(&points), 15_360.0);
    }

    #[test]
    fn traffic_baseline_does_not_change_bucketing() {
        let mut points: Vec<_> = (1..=MAX_TRAFFIC_CHART_POINTS as i64)
            .map(|ts| TrafficDeltaPoint { ts, delta: 2.0 })
            .collect();
        assert_eq!(
            points_to_bps_data(&points, 600, Some(0)).len(),
            MAX_TRAFFIC_CHART_POINTS
        );
        points.push(TrafficDeltaPoint {
            ts: 301,
            delta: 1.0,
        });
        assert_eq!(
            points_to_bps_data(&points, 600, Some(0)),
            points_to_bps_data(&points, 600, None)
        );
    }

    #[test]
    fn sums_error_points_for_overlapping_dashboard_windows_from_one_history_read() {
        let points = vec![
            TrafficDeltaPoint { ts: 10, delta: 1.0 },
            TrafficDeltaPoint { ts: 20, delta: 2.0 },
            TrafficDeltaPoint { ts: 30, delta: 4.0 },
        ];
        assert_eq!(sum_points_since(&points, 0), 7.0);
        assert_eq!(sum_points_since(&points, 20), 6.0);
        assert_eq!(sum_points_since(&points, 31), 0.0);
    }

    #[test]
    fn dashboard_query_parsers_match_node_truthiness_and_parse_int() {
        assert_eq!(dashboard_user_id(None, "global"), "global");
        assert_eq!(dashboard_user_id(Some(""), "global"), "global");
        assert_eq!(dashboard_user_id(Some("   "), "global"), "   ");
        assert_eq!(dashboard_user_id(Some(" user "), "global"), " user ");

        assert_eq!(crate::node_compat::parse_i64_or(None, 3600), 3600);
        assert_eq!(crate::node_compat::parse_i64_or(Some("30x"), 3600), 30);
        assert_eq!(crate::node_compat::parse_i64_or(Some("  +3.9"), 3600), 3);
        assert_eq!(crate::node_compat::parse_i64_or(Some("-1abc"), 3600), -1);
        assert_eq!(crate::node_compat::parse_i64_or(Some("0x10"), 3600), 0);
        assert_eq!(crate::node_compat::parse_i64_or(Some("abc"), 3600), 3600);
    }

    #[test]
    fn active_ip_normalizers_match_node_number_and_string_rules() {
        let item = normalize_active_ip_item(&json!({
            "ip": 123,
            "last_seen_at": "2026-07-06T19:14:08Z",
            "active_conns": "3.9"
        }))
        .expect("active IP item");
        assert_eq!(item.get("ip"), Some(&json!("123")));
        assert_eq!(item.get("active_conns"), Some(&json!(3)));

        assert_eq!(normalize_active_ip_count(Some(&json!(true))), 1);
        assert_eq!(normalize_active_ip_count(Some(&json!(""))), 0);
        assert_eq!(normalize_active_ip_count(Some(&json!("bad"))), 0);
        assert_eq!(normalize_active_ip_count(Some(&json!(-1))), 0);
        assert_eq!(normalize_active_ip_count(Some(&json!([5]))), 5);
        assert_eq!(normalize_active_ip_count(Some(&json!([1, 2]))), 0);

        assert_eq!(normalize_active_ip_window_seconds(None), 120);
        assert_eq!(normalize_active_ip_window_seconds(Some(&Value::Null)), 120);
        assert_eq!(normalize_active_ip_window_seconds(Some(&json!(""))), 1);
        assert_eq!(normalize_active_ip_window_seconds(Some(&json!("3.9"))), 3);
        assert_eq!(normalize_active_ip_window_seconds(Some(&json!("bad"))), 120);
    }

    #[test]
    fn host_traffic_normalizer_coerces_host_like_node_string() {
        let item = normalize_host_traffic_item(&json!({
            "host": 123,
            "total_in": "10.5",
            "total_out": true,
            "error_5xx": "bad",
            "active_ip_count": "2.9"
        }))
        .expect("host item");
        assert_eq!(item.get("host"), Some(&json!("123")));
        assert_eq!(item.get("total_in"), Some(&json!(10.5)));
        assert_eq!(item.get("total_out"), Some(&json!(1.0)));
        assert_eq!(item.get("error_5xx"), Some(&json!(0.0)));
        assert_eq!(item.get("active_ip_count"), Some(&json!(2)));
    }

    #[test]
    fn localizes_dashboard_route_text() {
        let translator = Translator::new("zh-CN");
        assert_eq!(dashboard_text(&translator, "inbound"), "入站");
        assert_eq!(
            dashboard_text(&translator, "statsLoadFailed"),
            "加载仪表盘统计失败"
        );
        assert_eq!(
            dashboard_text(&translator, "displayConfigSaveFailed"),
            "保存仪表盘展示配置失败"
        );
    }

    #[test]
    fn builds_snapshot_records_for_global_and_normalized_hosts() {
        let records = build_snapshot_records(&json!({
            "total_in": 100,
            "total_out": 40,
            "error_5xx": 2,
            "by_host": [
                { "host": "Example.COM:443", "total_in": 10, "total_out": 5, "error_5xx": 1 },
                { "host": "", "total_in": 999 }
            ]
        }));
        assert!(
            records
                .iter()
                .any(|record| record.host.is_none() && record.total_in == 100.0)
        );
        assert!(
            records
                .iter()
                .any(|record| record.host.as_deref() == Some("example.com"))
        );
    }

    #[test]
    fn builds_snapshot_records_for_stream_traffic() {
        let records = build_snapshot_records(&json!({
            "total_in": 100,
            "total_out": 40,
            "error_5xx": 2,
            "by_stream": [
                { "protocol": "tcp", "listen_port": 3306, "key": "tcp/3306", "total_in": 30, "total_out": 12, "error_5xx": 1 },
                { "protocol": "udp", "listen_port": 53, "key": "", "total_in": 999 }
            ]
        }));
        assert!(records.iter().any(|record| record.host.is_none()
            && record.stream.is_none()
            && record.total_in == 100.0));
        assert!(
            records
                .iter()
                .any(|record| record.stream.as_deref() == Some("tcp/3306")
                    && record.total_in == 30.0
                    && record.total_out == 12.0)
        );
        assert!(
            !records
                .iter()
                .any(|record| record.stream.as_deref() == Some(""))
        );
    }

    #[test]
    fn normalizes_stream_traffic_item() {
        let item = normalize_stream_traffic_item(&json!({
            "protocol": "tcp",
            "listen_port": 3306,
            "key": "tcp/3306",
            "total_in": 30.5,
            "total_out": 12,
            "error_5xx": 1,
            "active_conns": 3,
            "active_ip_count": 2
        }))
        .expect("stream traffic item");
        assert_eq!(item.get("protocol"), Some(&json!("tcp")));
        assert_eq!(item.get("listen_port"), Some(&json!(3306)));
        assert_eq!(item.get("key"), Some(&json!("tcp/3306")));
        assert_eq!(item.get("total_in"), Some(&json!(30.5)));
        assert_eq!(item.get("total_out"), Some(&json!(12.0)));
        assert_eq!(item.get("error_5xx"), Some(&json!(1.0)));
        assert_eq!(item.get("active_conns"), Some(&json!(3)));
        assert_eq!(item.get("active_ip_count"), Some(&json!(2)));
        assert!(normalize_stream_traffic_item(&json!({ "key": "" })).is_none());
    }

    #[test]
    fn parses_canonical_stream_traffic_keys() {
        assert_eq!(
            parse_stream_traffic_key(" TCP/3306 "),
            Some(("tcp".to_string(), 3306, "tcp/3306".to_string()))
        );
        assert_eq!(
            parse_stream_traffic_key("udp/53"),
            Some(("udp".to_string(), 53, "udp/53".to_string()))
        );
        assert!(parse_stream_traffic_key("http/80").is_none());
        assert!(parse_stream_traffic_key("tcp/0").is_none());
        assert!(parse_stream_traffic_key("tcp/65536").is_none());
    }
}
