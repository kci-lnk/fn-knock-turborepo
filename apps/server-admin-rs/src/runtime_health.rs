pub(crate) mod debug;
pub(crate) mod debug_resources;
pub(crate) mod operations;
#[cfg(test)]
mod persistence_tests;
pub(crate) mod planned_stop;
mod planned_stop_watch;
#[cfg(test)]
mod recovery_tests;
pub(crate) mod routes;

use std::{
    backtrace::Backtrace,
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{self, File, OpenOptions},
    future::Future,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex as StdMutex, Once, OnceLock,
        atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, Notify, RwLock, mpsc, oneshot};

use crate::{
    app_version::APP_LOCAL_VERSION,
    events::{RuntimeEventInput, publish_runtime_event},
    go_backend::{GATEWAY_HEALTH_AUTH_BRIDGE, GATEWAY_HEALTH_DATAPLANE, GATEWAY_HEALTH_PROCESS},
    state::AppState,
    time_utils,
};

const PROBE_INTERVAL: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const EVENT_WRITE_BUDGET: Duration = Duration::from_millis(100);
const SHUTDOWN_WRITE_BUDGET: Duration = Duration::from_secs(2);
const STARTUP_GRACE: Duration = Duration::from_secs(60);
const RESUME_GAP: Duration = Duration::from_secs(30);
const RESUME_RECOVERY_GRACE: Duration = Duration::from_secs(120);
const RUNTIME_STATE_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;
const SESSION_KEY: &str = "fn_knock:runtime:session:management";
const GATEWAY_INSTANCE_KEY: &str = "fn_knock:runtime:last_gateway_instance";
const MAX_PENDING_EVENTS: usize = 64;
const PENDING_EVENT_TTL: Duration = Duration::from_secs(60 * 60);
const SUPERVISOR_HINT_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const SUPERVISOR_TEMP_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_SUPERVISOR_HINTS: usize = 32;
const MAX_SUPERVISOR_TEMP_FILES: usize = 32;
const LOG_MAX_BYTES: u64 = 1 << 20;
const AUXILIARY_LOG_MAX_BYTES: u64 = 512 << 10;
const CRASH_MAX_BYTES: u64 = 512 << 10;
const LOG_QUEUE_SIZE: usize = 768;
const LOG_HIGH_QUEUE_SIZE: usize = 256;
const LOG_REPEAT_WINDOW: Duration = Duration::from_secs(60);
const LOG_REPEAT_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_LOG_REPEAT_KEYS: usize = 1024;
const SESSION_PHASE_STARTING: u8 = 0;
const SESSION_PHASE_RUNNING: u8 = 1;
const SESSION_PHASE_STOPPED: u8 = 2;

static PANIC_INSTANCE_ID: OnceLock<String> = OnceLock::new();

pub(crate) const COMPONENT_IDS: [&str; 6] = [
    "management",
    "gateway_process",
    "gateway_dataplane",
    "auth_bridge",
    "storage",
    "config_sync",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HealthStatus {
    Healthy,
    Degraded,
    Unhealthy,
    Unknown,
    Blocked,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProcessState {
    Running,
    Stopped,
    Unknown,
    NotApplicable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ComponentHealth {
    pub id: String,
    pub status: HealthStatus,
    pub process_state: ProcessState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<planned_stop::Lifecycle>,
    #[serde(skip)]
    probe_generation: u64,
    pub version: Option<String>,
    pub commit: Option<String>,
    pub pid: Option<u32>,
    pub instance_id: Option<String>,
    pub started_at: Option<String>,
    pub uptime_ms: Option<u64>,
    pub last_checked_at: Option<String>,
    pub last_success_at: Option<String>,
    pub consecutive_failures: u32,
    pub reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rss_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub go_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goroutines: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heap_alloc_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heap_sys_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_gc: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_proxy_requests: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_client_connections: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_client_connections: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_upstream_connections: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udp_sessions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udp_queued_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udp_queued_bytes_peak: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udp_queue_drops: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_depth: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_depth_peak: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_wait_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_wait_peak_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_operation_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canceled_operations: Option<u64>,
}

impl ComponentHealth {
    fn unknown(id: &str) -> Self {
        Self {
            id: id.to_string(),
            status: HealthStatus::Unknown,
            process_state: if matches!(id, "management" | "gateway_process") {
                ProcessState::Unknown
            } else {
                ProcessState::NotApplicable
            },
            lifecycle: None,
            probe_generation: 0,
            version: None,
            commit: None,
            pid: None,
            instance_id: None,
            started_at: None,
            uptime_ms: None,
            last_checked_at: None,
            last_success_at: None,
            consecutive_failures: 0,
            reason_code: Some("not_checked".to_string()),
            cpu_percent: None,
            rss_bytes: None,
            go_version: None,
            goroutines: None,
            heap_alloc_bytes: None,
            heap_sys_bytes: None,
            memory_limit_bytes: None,
            managed_memory_bytes: None,
            num_gc: None,
            active_proxy_requests: None,
            active_client_connections: None,
            idle_client_connections: None,
            open_upstream_connections: None,
            udp_sessions: None,
            udp_queued_bytes: None,
            udp_queued_bytes_peak: None,
            udp_queue_drops: None,
            latency_ms: None,
            queue_depth: None,
            queue_depth_peak: None,
            queue_wait_ms: None,
            queue_wait_peak_ms: None,
            active_operation_ms: None,
            canceled_operations: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RuntimeLogStatus {
    pub directory: String,
    pub bytes_used: u64,
    pub dropped_info: u64,
    pub oldest_at: Option<String>,
    pub newest_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RuntimeSnapshot {
    pub schema_version: u32,
    pub overall_status: HealthStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<planned_stop::Lifecycle>,
    pub last_checked_at: Option<String>,
    pub components: BTreeMap<String, ComponentHealth>,
    pub logs: RuntimeLogStatus,
    pub supervisor: String,
}

#[derive(Clone)]
pub(crate) struct RuntimeHealth {
    inner: Arc<RuntimeHealthInner>,
}

struct RuntimeHealthInner {
    debug: debug::DebugController,
    snapshot: RwLock<RuntimeSnapshot>,
    trackers: Mutex<BTreeMap<String, Tracker>>,
    pending_events: Mutex<VecDeque<PendingRuntimeEvent>>,
    event_flush: Mutex<Option<InFlightRuntimeEvent>>,
    logger: DiagnosticLogger,
    process_started: Instant,
    process_started_at: String,
    management_instance_id: String,
    seen_gateway_instance: Mutex<Option<String>>,
    pending_gateway_instance: Mutex<Option<String>>,
    supervisor_events_dir: PathBuf,
    monitor_done: Notify,
    monitor_stopped: AtomicBool,
    session_phase: AtomicU8,
    session_write: Mutex<()>,
    recovery_until_ms: AtomicI64,
    storage_probe: Mutex<Option<InFlightStorageProbe>>,
    planned_stop: planned_stop::StopController,
}

struct InFlightStorageProbe {
    started: Instant,
    future: Pin<Box<dyn Future<Output = bool> + Send>>,
}

struct Tracker {
    health: ComponentHealth,
    recovery_successes: u32,
    incident: Option<Incident>,
}

struct Incident {
    id: String,
    started_at_ms: i64,
}

struct PendingRuntimeEvent {
    queued_at: Instant,
    input: RuntimeEventInput,
}

struct InFlightRuntimeEvent {
    input: RuntimeEventInput,
    result: oneshot::Receiver<anyhow::Result<bool>>,
}

enum TrackerTransition {
    Failed(String),
    Recovered(Incident),
}

struct ProbeResult {
    ok: bool,
    reason_code: &'static str,
    metadata: ProbeMetadata,
}

#[derive(Default)]
struct ProbeMetadata {
    process_state: Option<ProcessState>,
    version: Option<String>,
    commit: Option<String>,
    pid: Option<u32>,
    instance_id: Option<String>,
    started_at: Option<String>,
    uptime_ms: Option<u64>,
    go_version: Option<String>,
    goroutines: Option<u64>,
    rss_bytes: Option<u64>,
    heap_alloc_bytes: Option<u64>,
    heap_sys_bytes: Option<u64>,
    memory_limit_bytes: Option<i64>,
    managed_memory_bytes: Option<u64>,
    num_gc: Option<u64>,
    active_proxy_requests: Option<u64>,
    active_client_connections: Option<u64>,
    idle_client_connections: Option<u64>,
    open_upstream_connections: Option<u64>,
    udp_sessions: Option<u64>,
    udp_queued_bytes: Option<u64>,
    udp_queued_bytes_peak: Option<u64>,
    udp_queue_drops: Option<u64>,
    latency_ms: Option<u64>,
    queue_depth: Option<u64>,
    queue_depth_peak: Option<u64>,
    queue_wait_ms: Option<u64>,
    queue_wait_peak_ms: Option<u64>,
    active_operation_ms: Option<u64>,
    canceled_operations: Option<u64>,
}

#[derive(Clone)]
struct DiagnosticLogger {
    info: mpsc::Sender<Vec<u8>>,
    high: mpsc::Sender<Vec<u8>>,
    dropped_info: Arc<AtomicU64>,
    directory: PathBuf,
    repeats: Arc<StdMutex<HashMap<String, RepeatEntry>>>,
    control: mpsc::Sender<DiagnosticControl>,
    writer: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

enum DiagnosticControl {
    Flush(oneshot::Sender<()>),
    Clear(oneshot::Sender<Result<(), String>>),
    Shutdown,
}

struct RepeatEntry {
    last: Instant,
    suppressed: u64,
}

impl RuntimeHealth {
    pub(crate) fn new(data_dir: &Path, supervisor: &str) -> anyhow::Result<Self> {
        let log_directory = data_dir.join("runtime/logs");
        enforce_runtime_log_caps(&log_directory);
        let logger = DiagnosticLogger::new(log_directory.clone()).unwrap_or_else(|error| {
            tracing::warn!(%error, path = %log_directory.display(), "operational diagnostic logger is unavailable");
            DiagnosticLogger::disabled(log_directory)
        });
        let mut components = BTreeMap::new();
        let mut trackers = BTreeMap::new();
        for id in COMPONENT_IDS {
            let health = ComponentHealth::unknown(id);
            components.insert(id.to_string(), health.clone());
            trackers.insert(
                id.to_string(),
                Tracker {
                    health,
                    recovery_successes: 0,
                    incident: None,
                },
            );
        }
        let process_started_at = time_utils::now_iso();
        let management_instance_id = uuid::Uuid::new_v4().simple().to_string();
        let _ = PANIC_INSTANCE_ID.set(management_instance_id.clone());
        let log_status = logger.status();
        Ok(Self {
            inner: Arc::new(RuntimeHealthInner {
                debug: debug::DebugController::default(),
                snapshot: RwLock::new(RuntimeSnapshot {
                    schema_version: 1,
                    overall_status: HealthStatus::Unknown,
                    lifecycle: None,
                    last_checked_at: None,
                    components,
                    logs: log_status,
                    supervisor: supervisor.to_string(),
                }),
                trackers: Mutex::new(trackers),
                pending_events: Mutex::new(VecDeque::new()),
                event_flush: Mutex::new(None),
                logger,
                process_started: Instant::now(),
                process_started_at,
                management_instance_id,
                seen_gateway_instance: Mutex::new(None),
                pending_gateway_instance: Mutex::new(None),
                supervisor_events_dir: data_dir.join("runtime/supervisor-events"),
                monitor_done: Notify::new(),
                monitor_stopped: AtomicBool::new(false),
                session_phase: AtomicU8::new(SESSION_PHASE_STARTING),
                session_write: Mutex::new(()),
                recovery_until_ms: AtomicI64::new(0),
                storage_probe: Mutex::new(None),
                planned_stop: planned_stop::StopController::new(data_dir, supervisor),
            }),
        })
    }

    pub(crate) async fn snapshot(&self) -> RuntimeSnapshot {
        let mut snapshot = self.inner.snapshot.read().await.clone();
        snapshot.logs = self.inner.logger.status();
        let stop = self.inner.planned_stop.lock();
        snapshot.lifecycle = stop.view();
        for (id, component) in &mut snapshot.components {
            if planned_stop::affected(id) {
                component.lifecycle = snapshot.lifecycle.clone();
                if component.lifecycle.is_none()
                    && component.probe_generation != stop.generation()
                    && component.status != HealthStatus::Unhealthy
                {
                    component.status = HealthStatus::Unknown;
                    component.reason_code = Some("awaiting_probe".into());
                }
                if component
                    .lifecycle
                    .as_ref()
                    .is_some_and(|view| view.phase == "stopped")
                    && id == "gateway_process"
                {
                    component.process_state = ProcessState::Stopped;
                }
            }
        }
        snapshot.overall_status = overall_status(
            snapshot
                .components
                .values()
                .map(|component| &component.status),
        );
        if snapshot.lifecycle.is_some() && snapshot.overall_status == HealthStatus::Healthy {
            snapshot.overall_status = HealthStatus::Unknown;
        }
        snapshot
    }

    pub(crate) fn logs_dir(&self) -> PathBuf {
        self.inner.logger.directory.clone()
    }

    pub(crate) fn operational_log(
        &self,
        level: &str,
        component: &str,
        event: &str,
        reason_code: &str,
        fields: Map<String, Value>,
    ) {
        self.inner
            .logger
            .log(level, component, event, reason_code, fields);
    }

    pub(crate) async fn flush_operational_log(&self) {
        self.inner.logger.flush().await;
    }

    pub(crate) async fn shutdown_operational_log(&self, timeout: Duration) -> bool {
        self.inner.logger.shutdown(timeout).await
    }

    pub(crate) async fn clear_operational_log(&self, component: &str) -> anyhow::Result<()> {
        match component {
            "management" => self.inner.logger.clear().await,
            "gateway_process" => {
                let directory = self.inner.logger.directory.clone();
                tokio::task::spawn_blocking(move || {
                    clear_external_rotating_log(&directory.join("gateway.jsonl"))
                })
                .await
                .map_err(|error| anyhow::anyhow!("gateway log clear task failed: {error}"))??;
                Ok(())
            }
            _ => anyhow::bail!("unsupported runtime log component"),
        }
    }

    pub(crate) async fn wait_stopped(&self, timeout: Duration) {
        let notified = self.inner.monitor_done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.inner.monitor_stopped.load(Ordering::Acquire) {
            return;
        }
        let _ = tokio::time::timeout(timeout, notified).await;
    }

    async fn initialize_session(&self, state: &AppState) -> anyhow::Result<()> {
        let previous = state
            .storage
            .store
            .get_string_value(SESSION_KEY)
            .await?
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        let clean_shutdown = previous.as_ref().is_some_and(|previous| {
            previous.get("state").and_then(Value::as_str) == Some("stopped")
        });
        // Clear the durable baseline before replacing the clean-stop marker.
        // Otherwise an interrupted startup can resurrect a pre-update instance
        // on retry and report a normal application restart as a gateway crash.
        if clean_shutdown {
            state.storage.store.delete_key(GATEWAY_INSTANCE_KEY).await?;
        }
        self.persist_session(state, "starting").await?;
        let previous_gateway = state
            .storage
            .store
            .get_string_value(GATEWAY_INSTANCE_KEY)
            .await?;
        *self.inner.seen_gateway_instance.lock().await = previous_gateway;
        if let Some(previous) = &previous
            && previous.get("state").and_then(Value::as_str) == Some("running")
        {
            let last_heartbeat = previous.get("heartbeat_at").and_then(Value::as_str);
            // Shell supervisors timestamp hints to whole seconds.
            let previous_exit_window = last_heartbeat
                .and_then(time_utils::parse_iso_ms)
                .zip(time_utils::parse_iso_ms(&self.inner.process_started_at))
                .map(|(heartbeat, started)| (heartbeat.div_euclid(1000) * 1000)..=started);
            if !self
                .import_supervisor_hints(state, previous_exit_window)
                .await
            {
                // A missing stop marker supplies no exit status.
                let previous_instance = previous.get("instance_id").and_then(Value::as_str);
                let incident_id = previous_instance
                    .map(str::to_owned)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
                let input = RuntimeEventInput {
                    happened_at: time_utils::now_iso(),
                    event_type: "FN_EVENT_RUNTIME_RESTARTED",
                    level: "INFO",
                    component: "management".to_string(),
                    payload: json!({
                        "component": "management",
                        "incident_id": incident_id,
                        "instance_id": self.inner.management_instance_id,
                        "previous_instance_id": previous_instance,
                        "reason_code": "stale_running_session",
                        "last_heartbeat_at": last_heartbeat,
                    }),
                };
                self.publish_or_buffer(state, input).await;
            }
        }
        Ok(())
    }

    async fn persist_session(&self, state: &AppState, session_state: &str) -> anyhow::Result<()> {
        let phase = match session_state {
            "starting" => SESSION_PHASE_STARTING,
            "running" => SESSION_PHASE_RUNNING,
            "stopped" => SESSION_PHASE_STOPPED,
            _ => anyhow::bail!("unsupported runtime session state"),
        };
        self.inner.session_phase.store(phase, Ordering::Release);
        self.persist_current_session(state).await
    }

    async fn persist_current_session(&self, state: &AppState) -> anyhow::Result<()> {
        let _write = self.inner.session_write.lock().await;
        let session_state = match self.inner.session_phase.load(Ordering::Acquire) {
            SESSION_PHASE_RUNNING => "running",
            SESSION_PHASE_STOPPED => "stopped",
            _ => "starting",
        };
        let raw = serde_json::to_string(&json!({
            "instance_id": self.inner.management_instance_id,
            "pid": std::process::id(),
            "started_at": self.inner.process_started_at,
            "heartbeat_at": time_utils::now_iso(),
            "state": session_state,
        }))?;
        let ttl = (session_state == "stopped").then_some(RUNTIME_STATE_TTL_SECONDS);
        state
            .storage
            .store
            .set_string_value_with_optional_ttl(SESSION_KEY, &raw, ttl)
            .await?;
        Ok(())
    }

    pub(crate) fn recovery_active(&self) -> bool {
        time_utils::now_ms() < self.inner.recovery_until_ms.load(Ordering::Acquire)
    }

    pub(crate) async fn component_ready(&self, id: &str) -> bool {
        let snapshot = self.inner.snapshot.read().await;
        let stop = self.inner.planned_stop.lock();
        !stop.suppresses(id, None)
            && snapshot.components.get(id).is_some_and(|component| {
                component.status == HealthStatus::Healthy
                    && (!planned_stop::affected(id)
                        || component.probe_generation == stop.generation())
            })
    }

    fn begin_resume_recovery(&self, state: &AppState, gap: Duration) {
        self.inner.recovery_until_ms.store(
            time_utils::now_ms() + RESUME_RECOVERY_GRACE.as_millis() as i64,
            Ordering::Release,
        );
        state.set_gateway_config_synced(false);
        state.request_gateway_config_reconcile();
        self.inner.logger.log(
            "WARN",
            "management",
            "resume_detected",
            "platform_resume",
            Map::from_iter([
                ("duration_ms".to_string(), json!(gap.as_millis())),
                ("recovery_kind".to_string(), json!("scheduler_gap")),
            ]),
        );
    }

    async fn run_storage_probe(&self, state: &AppState) -> (bool, u64) {
        let mut current = self.inner.storage_probe.lock().await;
        if current.is_none() {
            let store = state.storage.store.clone();
            *current = Some(InFlightStorageProbe {
                started: Instant::now(),
                future: Box::pin(async move { store.ping().await.is_ok() }),
            });
        }
        let probe = current.as_mut().expect("storage probe initialized");
        let result = tokio::time::timeout(PROBE_TIMEOUT, &mut probe.future).await;
        let latency_ms = probe.started.elapsed().as_millis() as u64;
        match result {
            Ok(ok) => {
                current.take();
                (ok, latency_ms)
            }
            Err(_) => (false, latency_ms),
        }
    }

    pub(crate) async fn mark_session_ready(&self, state: &AppState) -> anyhow::Result<()> {
        self.persist_session(state, "running").await
    }

    async fn publish_or_buffer(&self, state: &AppState, input: RuntimeEventInput) {
        let mut pending = self.inner.pending_events.lock().await;
        Self::enqueue_event(&mut pending, input);
        drop(pending);
        self.flush_pending(state).await;
    }

    fn enqueue_event(pending: &mut VecDeque<PendingRuntimeEvent>, input: RuntimeEventInput) {
        if pending.len() == MAX_PENDING_EVENTS {
            pending.pop_front();
        }
        pending.push_back(PendingRuntimeEvent {
            queued_at: Instant::now(),
            input,
        });
    }

    async fn flush_pending(&self, state: &AppState) {
        // One tracked writer continues independently of the probe budget. Keep
        // its receiver across probes: canceling/restarting a multi-step write
        // would starve it whenever a single stage exceeds the budget.
        let Ok(mut in_flight) = self.inner.event_flush.try_lock() else {
            return;
        };
        let deadline = tokio::time::Instant::now() + EVENT_WRITE_BUDGET;
        self.drain_events(state, &mut in_flight, deadline, false)
            .await;
    }

    async fn drain_events(
        &self,
        state: &AppState,
        in_flight: &mut Option<InFlightRuntimeEvent>,
        deadline: tokio::time::Instant,
        shutting_down: bool,
    ) {
        loop {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            let (input, result) = if let Some(write) = in_flight.as_mut() {
                let result = match tokio::time::timeout_at(deadline, &mut write.result).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) if shutting_down => {
                        // Registration may have closed during the last probe,
                        // or a writer may have exited without acknowledging a
                        // commit. Retry inline with the same dedupe key.
                        in_flight.take();
                        continue;
                    }
                    Ok(Err(error)) => Err(error.into()),
                    Err(_) => break,
                };
                (in_flight.take().unwrap().input, result)
            } else {
                let mut pending = self.inner.pending_events.lock().await;
                while pending
                    .front()
                    .is_some_and(|next| next.queued_at.elapsed() > PENDING_EVENT_TTL)
                {
                    pending.pop_front();
                }
                let Some(next) = pending.front() else { break };
                let input = next.input.clone();
                drop(pending);
                if shutting_down {
                    // The background registry is already closed at this point.
                    // Keep the head queued on cancellation; the dedupe key also
                    // protects a SQLite closure that commits after our deadline.
                    let result = match tokio::time::timeout_at(
                        deadline,
                        publish_runtime_event(state, input.clone()),
                    )
                    .await
                    {
                        Ok(result) => result,
                        Err(_) => break,
                    };
                    (input, result)
                } else {
                    let write_input = input.clone();
                    let write_state = state.clone();
                    let (sender, result) = oneshot::channel();
                    state.spawn_background("runtime-event-write", async move {
                        let result = publish_runtime_event(&write_state, write_input).await;
                        let _ = sender.send(result);
                    });
                    *in_flight = Some(InFlightRuntimeEvent { input, result });
                    continue;
                }
            };
            match result {
                Ok(_) => {
                    let mut pending = self.inner.pending_events.lock().await;
                    // Overflow may have evicted the head during this write.
                    if pending.front().is_some_and(|next| {
                        next.input.happened_at == input.happened_at
                            && next.input.event_type == input.event_type
                            && next.input.component == input.component
                            && next.input.payload == input.payload
                    }) {
                        pending.pop_front();
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, event_type = input.event_type, "failed to persist runtime event; retaining transition");
                    self.inner.logger.log(
                        "ERROR",
                        "storage",
                        "event_write_failed",
                        "sqlite_write_failed",
                        Map::new(),
                    );
                    break;
                }
            }
        }
    }

    async fn publish_lifecycle(
        &self,
        state: &AppState,
        event_type: &'static str,
        level: &'static str,
        component: &str,
        reason_code: &str,
        instance_id: Option<&str>,
    ) {
        if let Some(input) = self.record_lifecycle(
            state,
            event_type,
            level,
            component,
            reason_code,
            instance_id,
        ) {
            self.publish_or_buffer(state, input).await;
        }
    }

    fn record_lifecycle(
        &self,
        state: &AppState,
        event_type: &'static str,
        level: &'static str,
        component: &str,
        reason_code: &str,
        instance_id: Option<&str>,
    ) -> Option<RuntimeEventInput> {
        let mut fields = Map::new();
        if component == "management" {
            fields.insert("version".to_string(), json!(APP_LOCAL_VERSION));
            fields.insert("pid".to_string(), json!(std::process::id()));
        }
        self.inner.logger.log(
            level,
            component,
            match event_type {
                "FN_EVENT_RUNTIME_STARTED" => "started",
                "FN_EVENT_RUNTIME_STOPPED" => "stopped",
                "FN_EVENT_RUNTIME_RESTARTED" => "restarted",
                _ => "lifecycle",
            },
            reason_code,
            fields,
        );
        // Expected lifecycle changes belong in diagnostic logs only. Do not
        // create event-center records (and therefore notification work), even
        // when a notification rule explicitly includes INFO events.
        if matches!(
            event_type,
            "FN_EVENT_RUNTIME_STARTED" | "FN_EVENT_RUNTIME_STOPPED"
        ) || (event_type == "FN_EVENT_RUNTIME_RESTARTED" && reason_code == "platform_start")
        {
            return None;
        }
        Some(RuntimeEventInput {
            happened_at: time_utils::now_iso(),
            event_type,
            level,
            component: component.to_string(),
            payload: json!({
                "component": component,
                "incident_id": uuid::Uuid::new_v4().simple().to_string(),
                "instance_id": instance_id,
                "supervisor": state.settings.runtime_target,
                "reason_code": reason_code,
            }),
        })
    }

    async fn run_probe(&self, state: &AppState) {
        self.import_supervisor_hints(state, None).await;
        let sampled_generation = self.inner.planned_stop.lock().generation();
        let checked_at = time_utils::now_iso();
        let (runtime_info, process_health, dataplane_health, auth_health, storage) = tokio::join!(
            tokio::time::timeout(PROBE_TIMEOUT, state.gateway.client.get_runtime_info()),
            tokio::time::timeout(
                PROBE_TIMEOUT,
                state.gateway.client.health_serving(GATEWAY_HEALTH_PROCESS),
            ),
            tokio::time::timeout(
                PROBE_TIMEOUT,
                state
                    .gateway
                    .client
                    .health_serving(GATEWAY_HEALTH_DATAPLANE),
            ),
            tokio::time::timeout(
                PROBE_TIMEOUT,
                state
                    .gateway
                    .client
                    .health_serving(GATEWAY_HEALTH_AUTH_BRIDGE),
            ),
            self.run_storage_probe(state),
        );
        let (storage_ok, storage_latency_ms) = storage;
        let primary_queue = state.storage.store.primary_queue_status();
        let queue_saturation_threshold_ms = PROBE_TIMEOUT.as_millis() as u64;
        let primary_queue_saturated = primary_queue.queue_depth > 0
            && primary_queue
                .active_operation_ms
                .max(primary_queue.queue_wait_ms)
                >= queue_saturation_threshold_ms;

        let management = ProbeResult {
            ok: true,
            reason_code: "running",
            metadata: ProbeMetadata {
                process_state: Some(ProcessState::Running),
                version: Some(APP_LOCAL_VERSION.to_string()),
                commit: option_env!("FN_KNOCK_GIT_COMMIT").map(str::to_string),
                pid: Some(std::process::id()),
                instance_id: Some(self.inner.management_instance_id.clone()),
                started_at: Some(self.inner.process_started_at.clone()),
                uptime_ms: Some(self.inner.process_started.elapsed().as_millis() as u64),
                rss_bytes: current_process_rss_bytes(),
                ..ProbeMetadata::default()
            },
        };

        let runtime_value = match runtime_info {
            Ok(Ok(value)) => Some(value),
            _ => None,
        };
        if let Some(instance) = runtime_value
            .as_ref()
            .and_then(|value| value.get("instance_id"))
            .and_then(Value::as_str)
        {
            let replaced = self.inner.planned_stop.lock().replace_gateway(instance);
            if let Some(operation) = replaced {
                self.inner.logger.log(
                    "ERROR",
                    "gateway_process",
                    "stop_failed",
                    "gateway_replaced_during_stop",
                    Map::from_iter([("operation_id".into(), json!(operation.operation_id))]),
                );
                self.publish_lifecycle(
                    state,
                    "FN_EVENT_RUNTIME_STOP_FAILED",
                    "ERROR",
                    "gateway_process",
                    "gateway_replaced_during_stop",
                    Some(instance),
                )
                .await;
            }
        }
        let last_pid = self
            .inner
            .trackers
            .lock()
            .await
            .get("gateway_process")
            .and_then(|tracker| tracker.health.pid);
        let process_serving = matches!(process_health, Ok(Ok(true)));
        let process_metadata = runtime_value
            .as_ref()
            .map(runtime_metadata)
            .unwrap_or_else(|| ProbeMetadata {
                pid: last_pid,
                process_state: last_pid.map(|pid| match process_exists(pid) {
                    Some(true) => ProcessState::Running,
                    Some(false) => ProcessState::Stopped,
                    None => ProcessState::Unknown,
                }),
                ..ProbeMetadata::default()
            });
        let process_reason = if runtime_value.is_none() {
            match process_metadata.process_state {
                Some(ProcessState::Running) => "service_unresponsive",
                Some(ProcessState::Stopped) => "process_exited",
                _ => "runtime_info_unavailable",
            }
        } else if !process_serving {
            "grpc_health_not_serving"
        } else {
            "serving"
        };
        let gateway_process = ProbeResult {
            ok: runtime_value.is_some() && process_serving,
            reason_code: process_reason,
            metadata: process_metadata,
        };
        let gateway_dataplane = bool_probe(dataplane_health, "serving", "not_serving");
        let auth_bridge = bool_probe(auth_health, "connected", "not_connected");
        let storage = ProbeResult {
            ok: storage_ok && !primary_queue_saturated,
            reason_code: if !storage_ok {
                "sqlite_ping_failed"
            } else if primary_queue_saturated {
                "sqlite_primary_queue_saturated"
            } else {
                "sqlite_ping_ok"
            },
            metadata: ProbeMetadata {
                process_state: Some(ProcessState::NotApplicable),
                latency_ms: Some(storage_latency_ms),
                queue_depth: Some(primary_queue.queue_depth),
                queue_depth_peak: Some(primary_queue.queue_depth_peak),
                queue_wait_ms: Some(primary_queue.queue_wait_ms),
                queue_wait_peak_ms: Some(primary_queue.queue_wait_peak_ms),
                active_operation_ms: Some(primary_queue.active_operation_ms),
                canceled_operations: Some(primary_queue.canceled_operations),
                ..ProbeMetadata::default()
            },
        };
        let config_sync = ProbeResult {
            ok: state.gateway_config_synced(),
            reason_code: if state.gateway_config_synced() {
                "generation_synced"
            } else {
                "generation_pending"
            },
            metadata: ProbeMetadata {
                process_state: Some(ProcessState::NotApplicable),
                ..ProbeMetadata::default()
            },
        };

        let recovering = self.recovery_active();
        self.apply_probe(state, "management", management, &checked_at)
            .await;
        self.apply_sampled_probe(
            state,
            "gateway_process",
            gateway_process,
            &checked_at,
            recovering,
            Some(sampled_generation),
        )
        .await;
        let parent_unhealthy = self
            .inner
            .trackers
            .lock()
            .await
            .get("gateway_process")
            .is_some_and(|tracker| tracker.health.status == HealthStatus::Unhealthy);
        if parent_unhealthy {
            self.apply_sampled_blocked("gateway_dataplane", &checked_at, Some(sampled_generation))
                .await;
            self.apply_sampled_blocked("auth_bridge", &checked_at, Some(sampled_generation))
                .await;
        } else {
            self.apply_sampled_probe(
                state,
                "gateway_dataplane",
                gateway_dataplane,
                &checked_at,
                recovering,
                Some(sampled_generation),
            )
            .await;
            self.apply_sampled_probe(
                state,
                "auth_bridge",
                auth_bridge,
                &checked_at,
                recovering,
                Some(sampled_generation),
            )
            .await;
        }
        self.apply_sampled_probe(
            state,
            "storage",
            storage,
            &checked_at,
            recovering,
            Some(sampled_generation),
        )
        .await;
        self.apply_sampled_probe(
            state,
            "config_sync",
            config_sync,
            &checked_at,
            recovering,
            Some(sampled_generation),
        )
        .await;
        self.publish_snapshot(&checked_at).await;
        let recovery_complete = if recovering {
            let snapshot = self.inner.snapshot.read().await;
            [
                "gateway_process",
                "gateway_dataplane",
                "auth_bridge",
                "storage",
                "config_sync",
            ]
            .into_iter()
            .all(|id| {
                snapshot
                    .components
                    .get(id)
                    .is_some_and(|component| component.status == HealthStatus::Healthy)
            })
        } else {
            false
        };
        if recovery_complete {
            self.inner.recovery_until_ms.store(0, Ordering::Release);
            self.inner.logger.log(
                "INFO",
                "management",
                "resume_recovered",
                "platform_resume_recovered",
                Map::from_iter([("recovery_kind".to_string(), json!("scheduler_gap"))]),
            );
        }
        self.observe_gateway_instance(state).await;
        self.flush_pending(state).await;
    }

    async fn import_supervisor_hints(
        &self,
        state: &AppState,
        previous_exit_window: Option<std::ops::RangeInclusive<i64>>,
    ) -> bool {
        let directory = &self.inner.supervisor_events_dir;
        let Ok(mut reader) = tokio::fs::read_dir(directory).await else {
            return false;
        };
        let mut previous_exit_observed = false;
        let mut paths = Vec::new();
        let mut temporary_paths = Vec::new();
        while let Ok(Some(entry)) = reader.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("json") {
                paths.push(path);
                if paths.len() > MAX_SUPERVISOR_HINTS * 2 {
                    cleanup_supervisor_paths(&mut paths, SUPERVISOR_HINT_TTL, MAX_SUPERVISOR_HINTS)
                        .await;
                }
            } else if path.extension().and_then(|value| value.to_str()) == Some("tmp") {
                temporary_paths.push(path);
                if temporary_paths.len() > MAX_SUPERVISOR_TEMP_FILES * 2 {
                    cleanup_supervisor_paths(
                        &mut temporary_paths,
                        SUPERVISOR_TEMP_TTL,
                        MAX_SUPERVISOR_TEMP_FILES,
                    )
                    .await;
                }
            }
        }
        cleanup_supervisor_paths(
            &mut temporary_paths,
            SUPERVISOR_TEMP_TTL,
            MAX_SUPERVISOR_TEMP_FILES,
        )
        .await;
        cleanup_supervisor_paths(&mut paths, SUPERVISOR_HINT_TTL, MAX_SUPERVISOR_HINTS).await;
        paths.sort();
        for path in paths {
            let Ok(metadata) = tokio::fs::metadata(&path).await else {
                continue;
            };
            if metadata.len() > 8 * 1024 {
                let _ = tokio::fs::remove_file(path).await;
                continue;
            }
            let Ok(raw) = tokio::fs::read(&path).await else {
                continue;
            };
            let Ok(hint) = serde_json::from_slice::<Value>(&raw) else {
                let _ = tokio::fs::remove_file(path).await;
                continue;
            };
            let component = hint
                .get("component")
                .and_then(Value::as_str)
                .filter(|component| matches!(*component, "management" | "gateway_process"));
            let event = hint.get("event").and_then(Value::as_str);
            if let (Some(component), Some(event @ ("exited" | "stop_failed"))) = (component, event)
            {
                let reason_code = hint
                    .get("reason_code")
                    .and_then(Value::as_str)
                    .filter(|value| {
                        value
                            .chars()
                            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-'))
                    })
                    .unwrap_or("supervisor_exit");
                if component == "management"
                    && event == "exited"
                    && reason_code == "unexpected_exit"
                    && let Some(window) = &previous_exit_window
                    && let Some(hint_at) = hint
                        .get("time")
                        .and_then(Value::as_str)
                        .and_then(time_utils::parse_iso_ms)
                    && window.contains(&hint_at)
                {
                    previous_exit_observed = true;
                }
                self.publish_or_buffer(
                    state,
                    RuntimeEventInput {
                        happened_at: time_utils::now_iso(),
                        event_type: if event == "stop_failed" { "FN_EVENT_RUNTIME_STOP_FAILED" } else { "FN_EVENT_RUNTIME_ABNORMAL_EXIT" },
                        level: "ERROR",
                        component: component.to_string(),
                        payload: json!({
                            "component": component,
                            "incident_id": uuid::Uuid::new_v4().simple().to_string(),
                            "reason_code": reason_code,
                            "supervisor": state.settings.runtime_target,
                            "operation_id": hint.pointer("/fields/operation_id").cloned().unwrap_or(Value::Null),
                            "exit_code": hint.pointer("/fields/exit_code").cloned().unwrap_or(Value::Null),
                            "signal": hint.pointer("/fields/signal").cloned().unwrap_or(Value::Null),
                        }),
                    },
                )
                .await;
            }
            let _ = tokio::fs::remove_file(path).await;
        }
        previous_exit_observed
    }

    async fn apply_probe(&self, state: &AppState, id: &str, probe: ProbeResult, checked_at: &str) {
        self.apply_sampled_health(state, id, probe, checked_at, None)
            .await;
    }

    async fn apply_sampled_health(
        &self,
        state: &AppState,
        id: &str,
        probe: ProbeResult,
        checked_at: &str,
        sampled_generation: Option<u64>,
    ) {
        let mut event = None;
        let mut log_transition = None;
        {
            let mut trackers = self.inner.trackers.lock().await;
            let stop = self.inner.planned_stop.lock();
            if stop.suppresses(id, sampled_generation) {
                return;
            }

            let Some(tracker) = trackers.get_mut(id) else {
                tracing::debug!(id, "runtime health tracker not registered; skipping probe");
                return;
            };
            tracker.health.probe_generation = stop.generation();
            let previous_status = tracker.health.status.clone();
            apply_metadata(&mut tracker.health, probe.metadata);
            tracker.health.last_checked_at = Some(checked_at.to_string());
            tracker.health.reason_code = Some(probe.reason_code.to_string());
            if probe.ok {
                tracker.health.last_success_at = Some(checked_at.to_string());
            }
            match advance_tracker(tracker, probe.ok) {
                Some(TrackerTransition::Failed(incident_id)) => {
                    event = Some(("FN_EVENT_RUNTIME_HEALTH_FAILED", "ERROR", incident_id, None));
                }
                Some(TrackerTransition::Recovered(incident)) => {
                    event = Some((
                        "FN_EVENT_RUNTIME_RECOVERED",
                        "INFO",
                        incident.id,
                        Some((time_utils::now_ms() - incident.started_at_ms).max(0)),
                    ));
                }
                None => {}
            }
            if tracker.health.status != previous_status {
                log_transition = Some((
                    previous_status,
                    tracker.health.status.clone(),
                    tracker
                        .health
                        .reason_code
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string()),
                    storage_diagnostic_fields(&tracker.health),
                ));
            }
        }

        if let Some((previous, current, reason, mut fields)) = log_transition {
            let level = match current {
                HealthStatus::Unhealthy => "ERROR",
                HealthStatus::Degraded | HealthStatus::Blocked => "WARN",
                _ => "INFO",
            };
            fields.insert("previous_status".to_string(), json!(previous));
            fields.insert("status".to_string(), json!(current));
            self.inner
                .logger
                .log(level, id, "health_transition", &reason, fields);
        }

        if let Some((event_type, level, incident_id, duration_ms)) = event {
            let Some(health) = self
                .inner
                .trackers
                .lock()
                .await
                .get(id)
                .map(|tracker| tracker.health.clone())
            else {
                tracing::warn!(
                    id,
                    "runtime health tracker disappeared before event publish"
                );
                return;
            };
            let mut payload = json!({
                "component": id,
                "incident_id": incident_id,
                "instance_id": health.instance_id,
                "reason_code": health.reason_code,
                "supervisor": state.settings.runtime_target,
                "duration_ms": duration_ms,
                "pid": health.pid,
                "process_state": health.process_state,
                "consecutive_failures": health.consecutive_failures,
            });
            payload
                .as_object_mut()
                .unwrap()
                .extend(storage_diagnostic_fields(&health));
            self.publish_or_buffer(
                state,
                RuntimeEventInput {
                    happened_at: checked_at.to_string(),
                    event_type,
                    level,
                    component: id.to_string(),
                    payload,
                },
            )
            .await;
        }
    }

    #[cfg(test)]
    async fn apply_probe_maybe_recovering(
        &self,
        state: &AppState,
        id: &str,
        probe: ProbeResult,
        checked_at: &str,
        recovering: bool,
    ) {
        self.apply_sampled_probe(state, id, probe, checked_at, recovering, None)
            .await;
    }

    async fn apply_sampled_probe(
        &self,
        state: &AppState,
        id: &str,
        probe: ProbeResult,
        checked_at: &str,
        recovering: bool,
        sampled_generation: Option<u64>,
    ) {
        let starting = self
            .inner
            .trackers
            .lock()
            .await
            .get(id)
            .is_some_and(|tracker| {
                startup_grace_active(id, tracker, self.inner.process_started.elapsed())
            });
        if (!recovering && !starting) || probe.ok {
            self.apply_sampled_health(state, id, probe, checked_at, sampled_generation)
                .await;
            return;
        }
        let mut trackers = self.inner.trackers.lock().await;
        let stop = self.inner.planned_stop.lock();
        if stop.suppresses(id, sampled_generation) {
            return;
        }

        let Some(tracker) = trackers.get_mut(id) else {
            return;
        };
        tracker.health.probe_generation = stop.generation();
        apply_metadata(&mut tracker.health, probe.metadata);
        tracker.health.last_checked_at = Some(checked_at.to_string());
        tracker.health.reason_code = Some(if starting {
            probe.reason_code.to_string()
        } else {
            "resume_recovery".to_string()
        });
        // A suspend gap suppresses *new* incident escalation. It must not
        // erase or downgrade an incident that was already unhealthy before
        // the machine slept; successful probes will recover that incident via
        // the normal two-success path.
        if tracker.health.status != HealthStatus::Unhealthy {
            tracker.health.status = HealthStatus::Degraded;
        }
        tracker.health.consecutive_failures = 0;
        tracker.recovery_successes = 0;
    }

    async fn apply_sampled_blocked(
        &self,
        id: &str,
        checked_at: &str,
        sampled_generation: Option<u64>,
    ) {
        let mut trackers = self.inner.trackers.lock().await;
        let stop = self.inner.planned_stop.lock();
        if stop.suppresses(id, sampled_generation) {
            return;
        }

        let Some(tracker) = trackers.get_mut(id) else {
            tracing::debug!(
                id,
                "runtime health tracker not registered; skipping blocked state"
            );
            return;
        };
        tracker.health.probe_generation = stop.generation();
        let changed = tracker.health.status != HealthStatus::Blocked;
        tracker.health.status = HealthStatus::Blocked;
        tracker.health.process_state = ProcessState::NotApplicable;
        tracker.health.last_checked_at = Some(checked_at.to_string());
        tracker.health.reason_code = Some("gateway_process_unhealthy".to_string());
        tracker.health.consecutive_failures = 0;
        tracker.recovery_successes = 0;
        // Blocking explains the current dependency failure; it does not close an
        // incident already emitted for this component. Recover it after two good probes.
        drop(trackers);
        if changed {
            self.inner.logger.log(
                "WARN",
                id,
                "health_transition",
                "gateway_process_unhealthy",
                Map::from_iter([("status".to_string(), json!(HealthStatus::Blocked))]),
            );
        }
    }

    async fn publish_snapshot(&self, checked_at: &str) {
        let trackers = self.inner.trackers.lock().await;
        let components = trackers
            .iter()
            .map(|(id, tracker)| (id.clone(), tracker.health.clone()))
            .collect::<BTreeMap<_, _>>();
        let overall_status = overall_status(components.values().map(|component| &component.status));
        let mut snapshot = self.inner.snapshot.write().await;
        snapshot.overall_status = overall_status;
        snapshot.last_checked_at = Some(checked_at.to_string());
        snapshot.components = components;
        snapshot.logs = self.inner.logger.status();
    }

    async fn observe_gateway_instance(&self, state: &AppState) {
        let (instance, pid) = {
            let trackers = self.inner.trackers.lock().await;
            let Some(gateway) = trackers.get("gateway_process") else {
                return;
            };
            (gateway.health.instance_id.clone(), gateway.health.pid)
        };
        let Some(instance) = instance else { return };
        let mut seen = self.inner.seen_gateway_instance.lock().await;
        if seen.as_deref() == Some(instance.as_str()) {
            drop(seen);
            self.flush_gateway_instance(state).await;
            return;
        }
        let event_type = if seen.is_some() {
            "FN_EVENT_RUNTIME_RESTARTED"
        } else {
            "FN_EVENT_RUNTIME_STARTED"
        };
        let restarted = seen.is_some();
        let expected_start = self
            .inner
            .planned_stop
            .take_expected_start(pid, &instance)
            .await;
        let level = if restarted && !expected_start {
            "WARN"
        } else {
            "INFO"
        };
        if restarted {
            // A gateway process has no durable in-memory HostRules state. Do
            // not keep reporting the old generation as ready after a child
            // process restart; the singleton reconciler will reread the
            // latest persisted generation and retry publication.
            state.set_gateway_config_synced(false);
            state.request_gateway_config_reconcile();
        }
        // Acquire both destinations before committing the observation. There
        // must be no await between enqueueing its event and advancing `seen`:
        // cancellation during persistence used to emit a new incident on retry.
        let mut pending_instance = self.inner.pending_gateway_instance.lock().await;
        let mut pending_events = self.inner.pending_events.lock().await;
        if let Some(input) = self.record_lifecycle(
            state,
            event_type,
            level,
            "gateway_process",
            if expected_start {
                "platform_start"
            } else if seen.is_some() {
                "instance_changed"
            } else {
                "instance_observed"
            },
            Some(&instance),
        ) {
            Self::enqueue_event(&mut pending_events, input);
        }
        // Observation is independent of durable bookkeeping. A slow write
        // must not create a new restart incident on every subsequent probe.
        *seen = Some(instance.clone());
        *pending_instance = Some(instance);
        drop(pending_events);
        drop(pending_instance);
        drop(seen);
        self.flush_pending(state).await;
        self.flush_gateway_instance(state).await;
    }

    async fn flush_gateway_instance(&self, state: &AppState) {
        let Ok(mut pending) = self.inner.pending_gateway_instance.try_lock() else {
            return;
        };
        let Some(instance) = pending.as_ref() else {
            return;
        };
        if matches!(
            tokio::time::timeout(
                EVENT_WRITE_BUDGET,
                state.storage.store.set_string_value_with_optional_ttl(
                    GATEWAY_INSTANCE_KEY,
                    instance,
                    Some(RUNTIME_STATE_TTL_SECONDS),
                )
            )
            .await,
            Ok(Ok(_))
        ) {
            pending.take();
        }
    }

    async fn finish_monitor(&self, state: &AppState) {
        let deadline = tokio::time::Instant::now() + SHUTDOWN_WRITE_BUDGET;
        let _ = tokio::time::timeout_at(deadline, async {
            let _ = self.persist_session(state, "stopped").await;
            let mut in_flight = self.inner.event_flush.lock().await;
            self.drain_events(state, &mut in_flight, deadline, true)
                .await;
        })
        .await;
        let pending_count = self.inner.pending_events.lock().await.len();
        if pending_count > 0 {
            self.inner.logger.log(
                "WARN",
                "storage",
                "events_pending_at_shutdown",
                "sqlite_write_pending",
                Map::from_iter([("count".into(), json!(pending_count))]),
            );
        }
        self.inner.logger.flush().await;
        self.inner.monitor_stopped.store(true, Ordering::Release);
        self.inner.monitor_done.notify_waiters();
    }
}

fn storage_diagnostic_fields(health: &ComponentHealth) -> Map<String, Value> {
    [
        ("latency_ms", health.latency_ms),
        ("queue_depth", health.queue_depth),
        ("queue_depth_peak", health.queue_depth_peak),
        ("queue_wait_ms", health.queue_wait_ms),
        ("queue_wait_peak_ms", health.queue_wait_peak_ms),
        ("active_operation_ms", health.active_operation_ms),
        ("canceled_operations", health.canceled_operations),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key.to_string(), json!(value))))
    .collect()
}

async fn cleanup_supervisor_paths(paths: &mut Vec<PathBuf>, ttl: Duration, max_files: usize) {
    let mut retained = Vec::with_capacity(paths.len().min(max_files));
    for path in paths.drain(..) {
        let expired = tokio::fs::metadata(&path)
            .await
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > ttl);
        if expired {
            let _ = tokio::fs::remove_file(path).await;
        } else {
            retained.push(path);
        }
    }
    retained.sort();
    let excess = retained.len().saturating_sub(max_files);
    for path in retained.drain(..excess) {
        let _ = tokio::fs::remove_file(path).await;
    }
    *paths = retained;
}

fn startup_grace_active(id: &str, tracker: &Tracker, elapsed: Duration) -> bool {
    // Only initial gateway readiness gets a bounded grace period. Storage failures,
    // existing incidents and failures after the first successful probe remain visible.
    matches!(
        id,
        "gateway_process" | "gateway_dataplane" | "auth_bridge" | "config_sync"
    ) && elapsed < STARTUP_GRACE
        && tracker.health.last_success_at.is_none()
        && tracker.incident.is_none()
}

fn advance_tracker(tracker: &mut Tracker, success: bool) -> Option<TrackerTransition> {
    if success {
        tracker.health.consecutive_failures = 0;
        if tracker.incident.is_some()
            || matches!(
                tracker.health.status,
                HealthStatus::Unhealthy | HealthStatus::Degraded
            )
        {
            tracker.recovery_successes += 1;
            if tracker.recovery_successes >= 2 {
                tracker.health.status = HealthStatus::Healthy;
                return tracker.incident.take().map(TrackerTransition::Recovered);
            }
        } else {
            tracker.health.status = HealthStatus::Healthy;
            tracker.recovery_successes = 0;
        }
        return None;
    }

    tracker.recovery_successes = 0;
    tracker.health.consecutive_failures = tracker.health.consecutive_failures.saturating_add(1);
    if tracker.incident.is_some() {
        tracker.health.status = HealthStatus::Unhealthy;
        return None;
    }
    if tracker.health.consecutive_failures < 3 {
        tracker.health.status = HealthStatus::Degraded;
        return None;
    }
    if tracker.health.status == HealthStatus::Unhealthy {
        return None;
    }
    tracker.health.status = HealthStatus::Unhealthy;
    let incident = Incident {
        id: uuid::Uuid::new_v4().simple().to_string(),
        started_at_ms: time_utils::now_ms(),
    };
    let id = incident.id.clone();
    tracker.incident = Some(incident);
    Some(TrackerTransition::Failed(id))
}

pub(crate) async fn start_runtime_monitor(state: AppState) -> anyhow::Result<()> {
    let runtime = state.runtime_health.clone();
    if let Err(error) = runtime.initialize_session(&state).await {
        runtime.inner.logger.log(
            "ERROR",
            "storage",
            "session_write_failed",
            "runtime_session_initialization_failed",
            Map::from_iter([("result".to_string(), json!("failed"))]),
        );
        runtime.inner.logger.flush().await;
        return Err(error);
    }
    if let Err(error) = state.storage.store.purge_expired_keys().await {
        tracing::warn!(%error, "failed to purge expired storage keys during startup");
    }
    runtime
        .publish_lifecycle(
            &state,
            "FN_EVENT_RUNTIME_STARTED",
            "INFO",
            "management",
            "process_start",
            Some(&runtime.inner.management_instance_id),
        )
        .await;
    runtime.start_planned_stop_control(&state).await?;
    let task_state = state.clone();
    state.spawn_background("runtime-health-monitor", async move {
        let state = task_state;
        let mut probe = tokio::time::interval(PROBE_INTERVAL);
        probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_probe_tick = Instant::now();
        let mut last_probe_wall_ms = time_utils::now_ms();
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    runtime.publish_lifecycle(
                        &state,
                        "FN_EVENT_RUNTIME_STOPPED",
                        "INFO",
                        "management",
                        "graceful_shutdown",
                        Some(&runtime.inner.management_instance_id),
                    ).await;
                    runtime.finish_monitor(&state).await;
                    break;
                }
                _ = async {
                    tokio::select! {
                        _ = probe.tick() => {},
                        _ = runtime.inner.planned_stop.wake_probe.notified() => {},
                    }
                } => {
                    let monotonic_gap = last_probe_tick.elapsed();
                    let wall_now_ms = time_utils::now_ms();
                    let wall_gap = Duration::from_millis(
                        wall_now_ms.saturating_sub(last_probe_wall_ms).max(0) as u64,
                    );
                    let observed_gap = monotonic_gap.max(wall_gap);
                    if observed_gap > RESUME_GAP {
                        runtime.begin_resume_recovery(&state, observed_gap);
                    }
                    last_probe_tick = Instant::now();
                    last_probe_wall_ms = wall_now_ms;
                    runtime.run_probe(&state).await;
                }
            }
        }
    });
    Ok(())
}

fn bool_probe(
    result: Result<anyhow::Result<bool>, tokio::time::error::Elapsed>,
    success_reason: &'static str,
    failure_reason: &'static str,
) -> ProbeResult {
    let ok = matches!(result, Ok(Ok(true)));
    ProbeResult {
        ok,
        reason_code: if ok { success_reason } else { failure_reason },
        metadata: ProbeMetadata {
            process_state: Some(ProcessState::NotApplicable),
            ..ProbeMetadata::default()
        },
    }
}

fn runtime_metadata(value: &Value) -> ProbeMetadata {
    ProbeMetadata {
        process_state: Some(ProcessState::Running),
        version: Some(APP_LOCAL_VERSION.to_string()),
        commit: option_env!("FN_KNOCK_GATEWAY_COMMIT").map(str::to_string),
        pid: value
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
        instance_id: value
            .get("instance_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        started_at: value
            .get("started_at_unix_ms")
            .and_then(Value::as_i64)
            .map(time_utils::iso_from_ms),
        uptime_ms: value.get("uptime_ms").and_then(Value::as_u64),
        go_version: value
            .get("go_version")
            .and_then(Value::as_str)
            .map(str::to_string),
        goroutines: value.get("goroutines").and_then(Value::as_u64),
        rss_bytes: value
            .get("rss_bytes")
            .and_then(Value::as_u64)
            .filter(|value| *value > 0),
        heap_alloc_bytes: value.get("heap_alloc_bytes").and_then(Value::as_u64),
        heap_sys_bytes: value.get("heap_sys_bytes").and_then(Value::as_u64),
        memory_limit_bytes: value.get("memory_limit_bytes").and_then(Value::as_i64),
        managed_memory_bytes: value.get("managed_memory_bytes").and_then(Value::as_u64),
        num_gc: value.get("num_gc").and_then(Value::as_u64),
        active_proxy_requests: value.get("active_proxy_requests").and_then(Value::as_u64),
        active_client_connections: value
            .get("active_client_connections")
            .and_then(Value::as_u64),
        idle_client_connections: value.get("idle_client_connections").and_then(Value::as_u64),
        open_upstream_connections: value
            .get("open_upstream_connections")
            .and_then(Value::as_u64),
        udp_sessions: value.get("udp_sessions").and_then(Value::as_u64),
        udp_queued_bytes: value.get("udp_queued_bytes").and_then(Value::as_u64),
        udp_queued_bytes_peak: value.get("udp_queued_bytes_peak").and_then(Value::as_u64),
        udp_queue_drops: value.get("udp_queue_drops").and_then(Value::as_u64),
        ..ProbeMetadata::default()
    }
}

fn apply_metadata(health: &mut ComponentHealth, metadata: ProbeMetadata) {
    if let Some(value) = metadata.process_state {
        health.process_state = value;
    }
    if metadata.version.is_some() {
        health.version = metadata.version;
    }
    if metadata.commit.is_some() {
        health.commit = metadata.commit;
    }
    if metadata.pid.is_some() {
        health.pid = metadata.pid;
    }
    if metadata.instance_id.is_some() {
        health.instance_id = metadata.instance_id;
    }
    if metadata.started_at.is_some() {
        health.started_at = metadata.started_at;
    }
    if metadata.uptime_ms.is_some() {
        health.uptime_ms = metadata.uptime_ms;
    }
    if metadata.go_version.is_some() {
        health.go_version = metadata.go_version;
    }
    if metadata.goroutines.is_some() {
        health.goroutines = metadata.goroutines;
    }
    if metadata.rss_bytes.is_some() {
        health.rss_bytes = metadata.rss_bytes;
    }
    if metadata.heap_alloc_bytes.is_some() {
        health.heap_alloc_bytes = metadata.heap_alloc_bytes;
    }
    if metadata.heap_sys_bytes.is_some() {
        health.heap_sys_bytes = metadata.heap_sys_bytes;
    }
    if metadata.memory_limit_bytes.is_some() {
        health.memory_limit_bytes = metadata.memory_limit_bytes;
    }
    if metadata.managed_memory_bytes.is_some() {
        health.managed_memory_bytes = metadata.managed_memory_bytes;
    }
    if metadata.num_gc.is_some() {
        health.num_gc = metadata.num_gc;
    }
    if metadata.active_proxy_requests.is_some() {
        health.active_proxy_requests = metadata.active_proxy_requests;
    }
    if metadata.active_client_connections.is_some() {
        health.active_client_connections = metadata.active_client_connections;
    }
    if metadata.idle_client_connections.is_some() {
        health.idle_client_connections = metadata.idle_client_connections;
    }
    if metadata.open_upstream_connections.is_some() {
        health.open_upstream_connections = metadata.open_upstream_connections;
    }
    if metadata.udp_sessions.is_some() {
        health.udp_sessions = metadata.udp_sessions;
    }
    if metadata.udp_queued_bytes.is_some() {
        health.udp_queued_bytes = metadata.udp_queued_bytes;
    }
    if metadata.udp_queued_bytes_peak.is_some() {
        health.udp_queued_bytes_peak = metadata.udp_queued_bytes_peak;
    }
    if metadata.udp_queue_drops.is_some() {
        health.udp_queue_drops = metadata.udp_queue_drops;
    }
    if metadata.latency_ms.is_some() {
        health.latency_ms = metadata.latency_ms;
    }
    if metadata.queue_depth.is_some() {
        health.queue_depth = metadata.queue_depth;
    }
    if metadata.queue_depth_peak.is_some() {
        health.queue_depth_peak = metadata.queue_depth_peak;
    }
    if metadata.queue_wait_ms.is_some() {
        health.queue_wait_ms = metadata.queue_wait_ms;
    }
    if metadata.queue_wait_peak_ms.is_some() {
        health.queue_wait_peak_ms = metadata.queue_wait_peak_ms;
    }
    if metadata.active_operation_ms.is_some() {
        health.active_operation_ms = metadata.active_operation_ms;
    }
    if metadata.canceled_operations.is_some() {
        health.canceled_operations = metadata.canceled_operations;
    }
}

fn overall_status<'a>(statuses: impl Iterator<Item = &'a HealthStatus>) -> HealthStatus {
    let mut has_degraded = false;
    let mut has_unknown = false;
    for status in statuses {
        match status {
            HealthStatus::Unhealthy => return HealthStatus::Unhealthy,
            HealthStatus::Degraded | HealthStatus::Blocked => has_degraded = true,
            HealthStatus::Unknown => has_unknown = true,
            HealthStatus::Healthy => {}
        }
    }
    if has_degraded {
        HealthStatus::Degraded
    } else if has_unknown {
        HealthStatus::Unknown
    } else {
        HealthStatus::Healthy
    }
}

#[cfg(target_os = "linux")]
fn current_process_rss_bytes() -> Option<u64> {
    let raw = fs::read_to_string("/proc/self/statm").ok()?;
    let resident_pages = raw.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    // SAFETY: sysconf is read-only and does not retain any pointers.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (page_size > 0).then(|| resident_pages.saturating_mul(page_size as u64))
}

#[cfg(target_os = "macos")]
fn current_process_rss_bytes() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>();
    // SAFETY: proc_pidinfo writes at most `size` bytes into the valid buffer.
    let written = unsafe {
        libc::proc_pidinfo(
            std::process::id() as i32,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size as i32,
        )
    };
    if written != size as i32 {
        return None;
    }
    // SAFETY: a full proc_taskinfo value was initialized above.
    Some(unsafe { info.assume_init() }.pti_resident_size)
}

#[cfg(windows)]
fn current_process_rss_bytes() -> Option<u64> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut counters = std::mem::MaybeUninit::<PROCESS_MEMORY_COUNTERS>::zeroed();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the pseudo handle is valid for this process and the output buffer
    // is writable for exactly the size passed to the API.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), counters.as_mut_ptr(), size) };
    (ok != 0).then(|| unsafe { counters.assume_init() }.WorkingSetSize as u64)
}

#[cfg(target_os = "netbsd")]
fn current_process_rss_bytes() -> Option<u64> {
    // getrusage's ru_maxrss is the process's *peak* RSS, not its current
    // value -- unsuitable for a live sample series, since it never
    // decreases even after memory is freed. Use the kern.proc2 sysctl's
    // p_vm_rssize (current resident pages) instead, same as ps(1)/top(1).
    let mut info = std::mem::MaybeUninit::<libc::kinfo_proc2>::zeroed();
    let mut size = std::mem::size_of::<libc::kinfo_proc2>();
    let mib = [
        libc::CTL_KERN,
        libc::KERN_PROC2,
        libc::KERN_PROC_PID,
        std::process::id() as libc::c_int,
        size as libc::c_int,
        1,
    ];
    // SAFETY: `mib` is a valid 6-element MIB for NetBSD's kern.proc2/PID
    // query, and `info`/`size` describe a buffer sized for exactly one
    // kinfo_proc2 record.
    let ret = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            mib.len() as libc::c_uint,
            info.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null(),
            0,
        )
    };
    if ret != 0 || size != std::mem::size_of::<libc::kinfo_proc2>() {
        return None;
    }
    // SAFETY: sysctl reported success and filled the buffer completely.
    let info = unsafe { info.assume_init() };
    // SAFETY: sysconf is read-only and does not retain any pointers.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (page_size > 0 && info.p_vm_rssize >= 0).then(|| info.p_vm_rssize as u64 * page_size as u64)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "netbsd",
    windows
)))]
fn current_process_rss_bytes() -> Option<u64> {
    None
}

#[cfg(unix)]
fn process_exists(pid: u32) -> Option<bool> {
    // SAFETY: signal 0 performs existence/permission validation only.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if result == 0 {
        return Some(true);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::EPERM) => Some(true),
        Some(libc::ESRCH) => Some(false),
        _ => None,
    }
}

#[cfg(windows)]
fn process_exists(pid: u32) -> Option<bool> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    // SAFETY: the returned handle is checked and closed on every path.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return Some(false);
        }
        let mut exit_code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut exit_code) != 0;
        CloseHandle(handle);
        ok.then_some(exit_code == STILL_ACTIVE as u32)
    }
}

#[cfg(not(any(unix, windows)))]
fn process_exists(_pid: u32) -> Option<bool> {
    None
}

impl DiagnosticLogger {
    fn new(directory: PathBuf) -> anyhow::Result<Self> {
        fs::create_dir_all(&directory)?;
        set_private_dir_permissions(&directory)?;
        let (info_tx, info_rx) = mpsc::channel(LOG_QUEUE_SIZE);
        let (high_tx, high_rx) = mpsc::channel(LOG_HIGH_QUEUE_SIZE);
        let (control_tx, control_rx) = mpsc::channel(4);
        let path = directory.join("management.jsonl");
        let writer = tokio::spawn(diagnostic_writer(path, info_rx, high_rx, control_rx));
        Ok(Self {
            info: info_tx,
            high: high_tx,
            dropped_info: Arc::new(AtomicU64::new(0)),
            directory,
            repeats: Arc::new(StdMutex::new(HashMap::new())),
            control: control_tx,
            writer: Arc::new(Mutex::new(Some(writer))),
        })
    }

    fn disabled(directory: PathBuf) -> Self {
        let (info, info_rx) = mpsc::channel(1);
        let (high, high_rx) = mpsc::channel(1);
        let (control, control_rx) = mpsc::channel(1);
        drop((info_rx, high_rx, control_rx));
        Self {
            info,
            high,
            dropped_info: Arc::new(AtomicU64::new(0)),
            directory,
            repeats: Arc::new(StdMutex::new(HashMap::new())),
            control,
            writer: Arc::new(Mutex::new(None)),
        }
    }

    fn log(
        &self,
        level: &str,
        component: &str,
        event: &str,
        reason_code: &str,
        mut fields: Map<String, Value>,
    ) {
        let mut key = format!("{component}\0{event}\0{reason_code}");
        if component == "auth_bridge" && event == "request_timeout" {
            // Different blocked stages are different diagnostic signals, even
            // when they occur within the same repeat-suppression window.
            for field in ["operation", "phase"] {
                key.push('\0');
                key.push_str(&clean_identifier(
                    fields.get(field).and_then(Value::as_str).unwrap_or(""),
                ));
            }
        }
        let mut count = 1;
        // These are already edge-triggered. Suppressing by reason alone hides
        // degraded -> unhealthy escalation and subsequent incidents/recoveries.
        if event != "health_transition"
            && let Ok(mut repeats) = self.repeats.lock()
        {
            let now = Instant::now();
            repeats.retain(|_, entry| now.saturating_duration_since(entry.last) <= LOG_REPEAT_TTL);
            if let Some(previous) = repeats.get_mut(&key) {
                if now.saturating_duration_since(previous.last) < LOG_REPEAT_WINDOW {
                    previous.suppressed = previous.suppressed.saturating_add(1);
                    return;
                }
                count += previous.suppressed;
                *previous = RepeatEntry {
                    last: now,
                    suppressed: 0,
                };
            } else {
                if repeats.len() >= MAX_LOG_REPEAT_KEYS
                    && let Some(oldest) = repeats
                        .iter()
                        .min_by_key(|(_, entry)| entry.last)
                        .map(|(key, _)| key.clone())
                {
                    repeats.remove(&oldest);
                }
                repeats.insert(
                    key,
                    RepeatEntry {
                        last: now,
                        suppressed: 0,
                    },
                );
            }
        }
        if count > 1 {
            fields.insert("count".to_string(), json!(count));
        }
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "version"
                    | "commit"
                    | "pid"
                    | "status"
                    | "previous_status"
                    | "duration_ms"
                    | "generation"
                    | "count"
                    | "result"
                    | "protocol_version"
                    | "failure_class"
                    | "operation"
                    | "attempt"
                    | "retry_delay_ms"
                    | "recovery_kind"
                    | "queue_depth"
                    | "latency_ms"
                    | "queue_depth_peak"
                    | "queue_wait_ms"
                    | "queue_wait_peak_ms"
                    | "active_operation_ms"
                    | "canceled_operations"
                    | "max_in_flight"
                    | "phase"
                    | "phase_active_ms"
                    | "phase_elapsed_ms"
                    | "auth_mode"
                    | "capacity_wait_ms"
            )
        });
        let record = json!({
            "time": time_utils::now_iso(),
            "level": normalize_level(level),
            "component": clean_identifier(component),
            "event": clean_identifier(event),
            "reason_code": clean_identifier(reason_code),
            "fields": fields,
        });
        let Ok(mut bytes) = serde_json::to_vec(&record) else {
            return;
        };
        bytes.push(b'\n');
        if bytes.len() > 8 * 1024 {
            return;
        }
        if matches!(normalize_level(level), "WARN" | "ERROR") {
            let _ = self.high.try_send(bytes);
        } else if self.info.try_send(bytes).is_err() {
            self.dropped_info.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn status(&self) -> RuntimeLogStatus {
        if let Ok(mut repeats) = self.repeats.lock() {
            let now = Instant::now();
            repeats.retain(|_, entry| now.saturating_duration_since(entry.last) <= LOG_REPEAT_TTL);
        }
        let files = [
            "management.jsonl.1",
            "management.jsonl",
            "gateway.jsonl.1",
            "gateway.jsonl",
            "supervisor.jsonl.1",
            "supervisor.jsonl",
            "management-crash.log",
            "gateway-crash.log",
        ];
        let mut bytes_used = 0;
        let mut oldest = None;
        let mut newest = None;
        for file in files {
            if let Ok(metadata) = fs::metadata(self.directory.join(file)) {
                bytes_used += metadata.len();
                if let Ok(modified) = metadata.modified() {
                    oldest = Some(
                        oldest.map_or(modified, |value: std::time::SystemTime| value.min(modified)),
                    );
                    newest = Some(
                        newest.map_or(modified, |value: std::time::SystemTime| value.max(modified)),
                    );
                }
            }
        }
        RuntimeLogStatus {
            directory: "runtime/logs".to_string(),
            bytes_used,
            dropped_info: self.dropped_info.load(Ordering::Relaxed),
            oldest_at: oldest.map(system_time_iso),
            newest_at: newest.map(system_time_iso),
        }
    }

    async fn flush(&self) {
        let (sender, receiver) = oneshot::channel();
        if self
            .control
            .send(DiagnosticControl::Flush(sender))
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(2), receiver).await;
        }
    }

    async fn clear(&self) -> anyhow::Result<()> {
        let (sender, receiver) = oneshot::channel();
        tokio::time::timeout(
            Duration::from_secs(2),
            self.control.send(DiagnosticControl::Clear(sender)),
        )
        .await
        .map_err(|_| anyhow::anyhow!("diagnostic writer clear queue timed out"))?
        .map_err(|_| anyhow::anyhow!("diagnostic writer is unavailable"))?;
        let result = tokio::time::timeout(Duration::from_secs(2), receiver)
            .await
            .map_err(|_| anyhow::anyhow!("diagnostic writer clear timed out"))?
            .map_err(|_| anyhow::anyhow!("diagnostic writer stopped during clear"))?;
        result.map_err(anyhow::Error::msg)?;
        self.dropped_info.store(0, Ordering::Relaxed);
        if let Ok(mut repeats) = self.repeats.lock() {
            repeats.clear();
        }
        Ok(())
    }

    async fn shutdown(&self, timeout: Duration) -> bool {
        let Some(mut writer) = self.writer.lock().await.take() else {
            return true;
        };
        let deadline = tokio::time::Instant::now() + timeout;
        let command_sent = matches!(
            tokio::time::timeout_at(deadline, self.control.send(DiagnosticControl::Shutdown)).await,
            Ok(Ok(()))
        );
        if command_sent && tokio::time::timeout_at(deadline, &mut writer).await.is_ok() {
            return true;
        }
        writer.abort();
        let _ = writer.await;
        false
    }
}

async fn diagnostic_writer(
    path: PathBuf,
    mut info: mpsc::Receiver<Vec<u8>>,
    mut high: mpsc::Receiver<Vec<u8>>,
    mut control: mpsc::Receiver<DiagnosticControl>,
) {
    let mut writer = RotatingFile::new(path.clone(), LOG_MAX_BYTES).ok();
    loop {
        let next = tokio::select! {
            biased;
            command = control.recv() => {
                match command {
                    Some(DiagnosticControl::Flush(ack)) => {
                        while let Ok(bytes) = high.try_recv() { if let Some(writer) = writer.as_mut() { let _ = writer.write(&bytes); } }
                        while let Ok(bytes) = info.try_recv() { if let Some(writer) = writer.as_mut() { let _ = writer.write(&bytes); } }
                        if let Some(writer) = writer.as_mut() { let _ = writer.flush(); }
                        let _ = ack.send(());
                        continue;
                    }
                    Some(DiagnosticControl::Clear(ack)) => {
                        while high.try_recv().is_ok() {}
                        while info.try_recv().is_ok() {}
                        if writer.is_none() {
                            writer = RotatingFile::new(path.clone(), LOG_MAX_BYTES).ok();
                        }
                        let result = writer
                            .as_mut()
                            .ok_or_else(|| "diagnostic log file is unavailable".to_string())
                            .and_then(|writer| writer.clear().map_err(|error| error.to_string()));
                        let _ = ack.send(result);
                        continue;
                    }
                    Some(DiagnosticControl::Shutdown) => {
                        while let Ok(bytes) = high.try_recv() { if let Some(writer) = writer.as_mut() { let _ = writer.write(&bytes); } }
                        while let Ok(bytes) = info.try_recv() { if let Some(writer) = writer.as_mut() { let _ = writer.write(&bytes); } }
                        if let Some(writer) = writer.as_mut() { let _ = writer.flush(); }
                        break;
                    }
                    None => None,
                }
            },
            value = high.recv() => value,
            value = info.recv() => value,
        };
        let Some(bytes) = next else {
            while let Ok(bytes) = high.try_recv() {
                if let Some(writer) = writer.as_mut() {
                    let _ = writer.write(&bytes);
                }
            }
            while let Ok(bytes) = info.try_recv() {
                if let Some(writer) = writer.as_mut() {
                    let _ = writer.write(&bytes);
                }
            }
            break;
        };
        if writer.is_none() {
            writer = RotatingFile::new(path.clone(), LOG_MAX_BYTES).ok();
        }
        if let Some(writer) = writer.as_mut() {
            let _ = writer.write(&bytes);
        }
    }
}

pub(crate) struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    file: File,
    size: u64,
}

impl RotatingFile {
    pub(crate) fn new(path: PathBuf, max_bytes: u64) -> std::io::Result<Self> {
        cap_file_tail(&path, max_bytes)?;
        cap_file_tail(&rotated_path(&path), max_bytes)?;
        let file = private_append_file(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path,
            max_bytes,
            file,
            size,
        })
    }
    pub(crate) fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let bytes = if bytes.len() as u64 > self.max_bytes {
            &bytes[bytes.len() - self.max_bytes as usize..]
        } else {
            bytes
        };
        if self.size + bytes.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(bytes)?;
        self.size += bytes.len() as u64;
        Ok(())
    }
    fn rotate(&mut self) -> std::io::Result<()> {
        self.file.flush()?;
        let previous = rotated_path(&self.path);
        let _ = fs::remove_file(&previous);
        fs::rename(&self.path, previous)?;
        self.file = private_append_file(&self.path)?;
        self.size = 0;
        Ok(())
    }
    pub(crate) fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }

    fn clear(&mut self) -> std::io::Result<()> {
        self.file.flush()?;
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.size = 0;
        remove_file_if_exists(&rotated_path(&self.path))
    }
}

fn clear_external_rotating_log(path: &Path) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
        set_private_dir_permissions(directory)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    file.flush()?;
    set_private_file_permissions(path)?;
    remove_file_if_exists(&rotated_path(path))
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn rotated_path(path: &Path) -> PathBuf {
    path.with_file_name(format!(
        "{}.1",
        path.file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("management.jsonl")
    ))
}

fn enforce_runtime_log_caps(directory: &Path) {
    for (name, max_bytes) in [
        ("management.jsonl", LOG_MAX_BYTES),
        ("management.jsonl.1", LOG_MAX_BYTES),
        ("gateway.jsonl", LOG_MAX_BYTES),
        ("gateway.jsonl.1", LOG_MAX_BYTES),
        ("supervisor.jsonl", AUXILIARY_LOG_MAX_BYTES),
        ("supervisor.jsonl.1", AUXILIARY_LOG_MAX_BYTES),
        ("management-crash.log", CRASH_MAX_BYTES),
        ("gateway-crash.log", CRASH_MAX_BYTES),
        ("gateway-console.log", AUXILIARY_LOG_MAX_BYTES),
        ("gateway-console.log.1", AUXILIARY_LOG_MAX_BYTES),
    ] {
        let _ = cap_file_tail(&directory.join(name), max_bytes);
    }
}

fn cap_file_tail(path: &Path, max_bytes: u64) -> std::io::Result<()> {
    let Ok(metadata) = fs::metadata(path) else {
        return Ok(());
    };
    if metadata.len() <= max_bytes {
        return Ok(());
    }
    let mut source = File::open(path)?;
    source.seek(SeekFrom::End(-(max_bytes as i64)))?;
    let mut tail = Vec::with_capacity(max_bytes as usize);
    source.take(max_bytes).read_to_end(&mut tail)?;
    if let Some(newline) = tail.iter().position(|byte| *byte == b'\n')
        && newline + 1 < tail.len()
    {
        tail.drain(..=newline);
    }
    let mut target = OpenOptions::new().write(true).truncate(true).open(path)?;
    target.write_all(&tail)?;
    target.flush()?;
    set_private_file_permissions(path)
}

fn private_append_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(windows)]
    {
        // FILE_APPEND_DATA alone does not authorize SetEndOfFile. Request
        // generic write explicitly so clearing and rotation share one handle.
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(windows_sys::Win32::Foundation::GENERIC_WRITE);
    }
    let file = options.open(path)?;
    set_private_file_permissions(path)?;
    Ok(file)
}

fn normalize_level(level: &str) -> &'static str {
    match level {
        "ERROR" => "ERROR",
        "WARN" | "WARNING" => "WARN",
        _ => "INFO",
    }
}

fn clean_identifier(value: &str) -> String {
    value
        .chars()
        .filter(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-' | '.'))
        .take(128)
        .collect()
}

fn system_time_iso(value: std::time::SystemTime) -> String {
    let millis = value
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    time_utils::iso_from_ms(millis)
}

#[cfg(unix)]
fn set_private_dir_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}
#[cfg(not(unix))]
fn set_private_dir_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_private_file_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}
#[cfg(not(unix))]
fn set_private_file_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

pub(crate) fn install_panic_hook(data_dir: &Path) {
    static INSTALL: Once = Once::new();
    let crash_path = data_dir.join("runtime/logs/management-crash.log");
    INSTALL.call_once(move || {
        if let Some(parent) = crash_path.parent() {
            let _ = fs::create_dir_all(parent);
            let _ = set_private_dir_permissions(parent);
        }
        let _ = cap_file_tail(&crash_path, CRASH_MAX_BYTES);
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info
                .location()
                .map(|location| {
                    format!(
                        "{}:{}",
                        Path::new(location.file())
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("unknown"),
                        location.line()
                    )
                })
                .unwrap_or_else(|| "unknown".to_string());
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic");
            let message = routes::redact_string(message);
            let backtrace = redact_backtrace(&Backtrace::force_capture().to_string());
            let record = format!(
                "time={} version={} instance={} location={} panic={}\n{}\n",
                time_utils::now_iso(),
                APP_LOCAL_VERSION,
                PANIC_INSTANCE_ID
                    .get()
                    .map(String::as_str)
                    .unwrap_or("management"),
                location,
                truncate(&message, 512),
                backtrace
            );
            let record = truncate(&record, CRASH_MAX_BYTES as usize);
            let _ = cap_crash_file(&crash_path, record.len() as u64);
            if let Ok(mut file) = private_append_file(&crash_path) {
                let _ = file.write_all(record.as_bytes());
                let _ = file.flush();
            }
            previous(info);
        }));
    });
}

fn cap_crash_file(path: &Path, incoming_bytes: u64) -> std::io::Result<()> {
    if fs::metadata(path)
        .map(|metadata| metadata.len().saturating_add(incoming_bytes) > CRASH_MAX_BYTES)
        .unwrap_or(false)
    {
        File::create(path)?;
        set_private_file_permissions(path)?;
    }
    Ok(())
}

fn redact_backtrace(value: &str) -> String {
    value
        .lines()
        .take(128)
        .map(|line| {
            line.split_whitespace()
                .map(|part| {
                    if part.starts_with('/') || (part.len() > 2 && part.as_bytes()[1] == b':') {
                        part.rsplit(['/', '\\'])
                            .next()
                            .filter(|value| !value.is_empty())
                            .unwrap_or("[path]")
                            .to_string()
                    } else {
                        part.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn truncate(value: &str, max: usize) -> &str {
    if value.len() <= max {
        return value;
    }
    let mut boundary = max;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    &value[..boundary]
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) async fn runtime_test_state() -> (tempfile::TempDir, AppState) {
        let directory = tempfile::tempdir().unwrap();
        let mut settings = crate::settings::Settings::from_env();
        settings.data_dir = directory.path().join("data");
        settings.sqlite_path = directory.path().join("fn-knock.sqlite3");
        settings.gateway_config_dir = directory.path().join("gateway");
        settings.go_backend_grpc_addr = "127.0.0.1:1".to_string();
        settings.internal_rpc_token = "runtime-health-test".to_string();
        settings.altcha_hmac_key = Some("runtime-health-altcha-key".to_string());
        let state = AppState::new(settings).await.unwrap();
        (directory, state)
    }

    #[test]
    fn overall_status_prioritizes_failure_and_degradation() {
        assert_eq!(
            overall_status([&HealthStatus::Healthy, &HealthStatus::Healthy].into_iter()),
            HealthStatus::Healthy
        );
        assert_eq!(
            overall_status([&HealthStatus::Healthy, &HealthStatus::Blocked].into_iter()),
            HealthStatus::Degraded
        );
        assert_eq!(
            overall_status([&HealthStatus::Degraded, &HealthStatus::Unhealthy].into_iter()),
            HealthStatus::Unhealthy
        );
    }

    #[test]
    fn backtrace_redaction_removes_absolute_paths() {
        let redacted = redact_backtrace(
            "1: fn_name at /Users/example/project/src/main.rs:42\n2: C:\\secret\\main.rs:7",
        );
        assert!(!redacted.contains("/Users/example"));
        assert!(!redacted.contains("C:\\secret"));
    }

    #[test]
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "netbsd",
        windows
    ))]
    fn current_process_rss_is_reported() {
        assert!(current_process_rss_bytes().is_some_and(|bytes| bytes > 0));
    }

    #[test]
    fn tracker_requires_three_failures_and_two_successes() {
        let mut tracker = Tracker {
            health: ComponentHealth::unknown("storage"),
            recovery_successes: 0,
            incident: None,
        };
        assert!(advance_tracker(&mut tracker, false).is_none());
        assert_eq!(tracker.health.status, HealthStatus::Degraded);
        assert!(advance_tracker(&mut tracker, false).is_none());
        assert!(matches!(
            advance_tracker(&mut tracker, false),
            Some(TrackerTransition::Failed(_))
        ));
        assert_eq!(tracker.health.status, HealthStatus::Unhealthy);
        assert!(advance_tracker(&mut tracker, false).is_none());
        assert!(advance_tracker(&mut tracker, true).is_none());
        assert_eq!(tracker.health.status, HealthStatus::Unhealthy);
        assert!(matches!(
            advance_tracker(&mut tracker, true),
            Some(TrackerTransition::Recovered(_))
        ));
        assert_eq!(tracker.health.status, HealthStatus::Healthy);
    }

    #[test]
    fn diagnostic_log_failure_does_not_block_runtime_initialization() {
        let directory = tempfile::tempdir().unwrap();
        let blocked_data_dir = directory.path().join("data-file");
        std::fs::write(&blocked_data_dir, b"not a directory").unwrap();
        let runtime = RuntimeHealth::new(&blocked_data_dir, "test").unwrap();
        assert_eq!(runtime.logs_dir(), blocked_data_dir.join("runtime/logs"));
        runtime.operational_log(
            "INFO",
            "management",
            "test",
            "logger_unavailable",
            Map::new(),
        );
        assert_eq!(runtime.inner.logger.dropped_info.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn diagnostic_logger_bounds_queue_and_aggregates_repeats() {
        let directory = tempfile::tempdir().unwrap();
        let (info, mut info_rx) = mpsc::channel(2);
        let (high, _high_rx) = mpsc::channel(1);
        let (control, _control_rx) = mpsc::channel(1);
        let logger = DiagnosticLogger {
            info,
            high,
            dropped_info: Arc::new(AtomicU64::new(0)),
            directory: directory.path().to_path_buf(),
            repeats: Arc::new(StdMutex::new(HashMap::new())),
            control,
            writer: Arc::new(Mutex::new(None)),
        };
        logger.log("INFO", "storage", "write_failed", "sqlite_busy", Map::new());
        logger.log("INFO", "storage", "write_failed", "sqlite_busy", Map::new());
        {
            let mut repeats = logger.repeats.lock().unwrap();
            let repeat = repeats
                .get_mut("storage\0write_failed\0sqlite_busy")
                .unwrap();
            repeat.last = Instant::now() - Duration::from_secs(61);
        }
        logger.log("INFO", "storage", "write_failed", "sqlite_busy", Map::new());
        let _first = info_rx.try_recv().unwrap();
        let aggregated: Value = serde_json::from_slice(&info_rx.try_recv().unwrap()).unwrap();
        assert_eq!(
            aggregated.pointer("/fields/count").and_then(Value::as_u64),
            Some(2)
        );

        logger.log("INFO", "management", "one", "queue_test", Map::new());
        logger.log("INFO", "management", "two", "queue_test", Map::new());
        logger.log("INFO", "management", "three", "queue_test", Map::new());
        assert_eq!(logger.dropped_info.load(Ordering::Relaxed), 1);

        {
            let mut repeats = logger.repeats.lock().unwrap();
            repeats.clear();
            repeats.insert(
                "expired".to_string(),
                RepeatEntry {
                    last: Instant::now() - LOG_REPEAT_TTL - Duration::from_secs(1),
                    suppressed: 0,
                },
            );
        }
        for index in 0..MAX_LOG_REPEAT_KEYS + 100 {
            logger.log(
                "INFO",
                "management",
                "bounded_repeat",
                &format!("reason_{index}"),
                Map::new(),
            );
        }
        let repeats = logger.repeats.lock().unwrap();
        assert_eq!(repeats.len(), MAX_LOG_REPEAT_KEYS);
        assert!(!repeats.contains_key("expired"));
    }

    #[test]
    fn rotating_diagnostic_file_stays_within_two_bounded_generations() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("management.jsonl");
        let previous = path.with_file_name("management.jsonl.1");
        std::fs::write(&path, [b'z'; 128]).unwrap();
        std::fs::write(&previous, [b'p'; 128]).unwrap();
        let mut writer = RotatingFile::new(path.clone(), 64).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() <= 64);
        assert!(std::fs::metadata(&previous).unwrap().len() <= 64);
        writer.write(&[b'x'; 40]).unwrap();
        writer.write(&[b'y'; 40]).unwrap();
        writer.write(&[b'w'; 96]).unwrap();
        writer.flush().unwrap();
        for file in [path.clone(), path.with_file_name("management.jsonl.1")] {
            let metadata = std::fs::metadata(&file).unwrap();
            assert!(metadata.len() <= 64);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
            }
        }
    }

    #[tokio::test]
    async fn clearing_management_log_discards_queue_rotation_and_counters() {
        let directory = tempfile::tempdir().unwrap();
        let logger = DiagnosticLogger::new(directory.path().to_path_buf()).unwrap();
        logger.log("INFO", "management", "ready", "serving", Map::new());
        logger.log("INFO", "management", "ready", "serving", Map::new());
        logger.dropped_info.store(3, Ordering::Relaxed);
        std::fs::write(directory.path().join("management.jsonl.1"), b"old\n").unwrap();

        logger.clear().await.unwrap();

        assert_eq!(
            std::fs::metadata(directory.path().join("management.jsonl"))
                .unwrap()
                .len(),
            0
        );
        assert!(!directory.path().join("management.jsonl.1").exists());
        assert_eq!(logger.dropped_info.load(Ordering::Relaxed), 0);
        assert!(logger.repeats.lock().unwrap().is_empty());
        assert!(logger.shutdown(Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn diagnostic_logger_shutdown_flushes_pending_records_and_is_idempotent() {
        let directory = tempfile::tempdir().unwrap();
        let logger = DiagnosticLogger::new(directory.path().to_path_buf()).unwrap();
        logger.log(
            "INFO",
            "management",
            "stopped",
            "graceful_shutdown",
            Map::new(),
        );

        assert!(logger.shutdown(Duration::from_secs(2)).await);
        assert!(logger.shutdown(Duration::from_secs(2)).await);
        let contents = std::fs::read_to_string(directory.path().join("management.jsonl")).unwrap();
        assert!(contents.contains("\"reason_code\":\"graceful_shutdown\""));
    }

    #[tokio::test]
    async fn diagnostic_logger_preserves_auth_timeout_phases() {
        let directory = tempfile::tempdir().unwrap();
        let logger = DiagnosticLogger::new(directory.path().to_path_buf()).unwrap();
        logger.log(
            "WARN",
            "auth_bridge",
            "request_timeout",
            "handler_deadline_exceeded",
            Map::from_iter([
                ("phase".into(), json!("mobility_lock")),
                ("phase_active_ms".into(), json!(4700)),
                (
                    "phase_elapsed_ms".into(),
                    json!({"sqlite_primary_wait": 31}),
                ),
                ("cookie".into(), json!("must-not-be-logged")),
            ]),
        );
        assert!(logger.shutdown(Duration::from_secs(2)).await);
        let text = std::fs::read_to_string(directory.path().join("management.jsonl")).unwrap();
        let record: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(record["fields"]["phase"], "mobility_lock");
        assert_eq!(record["fields"]["phase_active_ms"], 4700);
        assert_eq!(
            record["fields"]["phase_elapsed_ms"]["sqlite_primary_wait"],
            31
        );
        assert!(record["fields"].get("cookie").is_none());
    }

    #[tokio::test]
    async fn auth_timeout_deduplication_preserves_distinct_phases() {
        let directory = tempfile::tempdir().unwrap();
        let logger = DiagnosticLogger::new(directory.path().to_path_buf()).unwrap();
        for phase in ["mobility_lock", "sqlite_primary_wait", "mobility_lock"] {
            logger.log(
                "WARN",
                "auth_bridge",
                "request_timeout",
                "handler_deadline_exceeded",
                Map::from_iter([
                    ("operation".into(), json!("authorize_http")),
                    ("phase".into(), json!(phase)),
                ]),
            );
        }
        assert!(logger.shutdown(Duration::from_secs(2)).await);
        let text = std::fs::read_to_string(directory.path().join("management.jsonl")).unwrap();
        let rows: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            rows.len(),
            2,
            "distinct phases must survive; identical repeats stay bounded"
        );
        assert_eq!(rows[0]["fields"]["phase"], "mobility_lock");
        assert_eq!(rows[1]["fields"]["phase"], "sqlite_primary_wait");
    }

    #[test]
    fn clearing_external_log_keeps_current_file_and_removes_rotation() {
        let directory = tempfile::tempdir().unwrap();
        let current = directory.path().join("gateway.jsonl");
        let previous = directory.path().join("gateway.jsonl.1");
        std::fs::write(&current, b"current\n").unwrap();
        std::fs::write(&previous, b"previous\n").unwrap();

        clear_external_rotating_log(&current).unwrap();

        assert_eq!(std::fs::metadata(&current).unwrap().len(), 0);
        assert!(!previous.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&current).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn startup_repairs_all_fixed_runtime_log_caps() {
        let directory = tempfile::tempdir().unwrap();
        for (name, max_bytes) in [
            ("management.jsonl", LOG_MAX_BYTES),
            ("management.jsonl.1", LOG_MAX_BYTES),
            ("gateway.jsonl", LOG_MAX_BYTES),
            ("gateway.jsonl.1", LOG_MAX_BYTES),
            ("supervisor.jsonl", AUXILIARY_LOG_MAX_BYTES),
            ("supervisor.jsonl.1", AUXILIARY_LOG_MAX_BYTES),
            ("management-crash.log", CRASH_MAX_BYTES),
            ("gateway-crash.log", CRASH_MAX_BYTES),
            ("gateway-console.log", AUXILIARY_LOG_MAX_BYTES),
            ("gateway-console.log.1", AUXILIARY_LOG_MAX_BYTES),
        ] {
            std::fs::write(
                directory.path().join(name),
                vec![b'x'; max_bytes as usize + 64],
            )
            .unwrap();
        }

        enforce_runtime_log_caps(directory.path());

        for entry in std::fs::read_dir(directory.path()).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let max_bytes =
                if name.starts_with("management.jsonl") || name.starts_with("gateway.jsonl") {
                    LOG_MAX_BYTES
                } else {
                    AUXILIARY_LOG_MAX_BYTES
                };
            assert!(entry.metadata().unwrap().len() <= max_bytes);
        }
    }

    #[tokio::test]
    async fn only_a_matching_management_exit_replaces_the_unconfirmed_event() {
        for (hint_time, reason, expected_restarts) in [
            ("2000-01-01T00:00:01Z", "unexpected_exit", 0),
            ("2000-01-01T00:00:00Z", "unexpected_exit", 1),
            ("2000-01-01T00:00:01Z", "startup_exit", 1),
        ] {
            let (_directory, state) = runtime_test_state().await;
            let runtime = &state.runtime_health;
            state
                .storage
                .store
                .set_string_value_with_optional_ttl(
                    SESSION_KEY,
                    &json!({
                        "instance_id": "previous",
                        "state": "running",
                        "heartbeat_at": "2000-01-01T00:00:01.900Z",
                    })
                    .to_string(),
                    None,
                )
                .await
                .unwrap();
            let hints = &runtime.inner.supervisor_events_dir;
            tokio::fs::create_dir_all(hints).await.unwrap();
            tokio::fs::write(
                hints.join("management-exit.json"),
                json!({
                    "time": hint_time,
                    "component": "management",
                    "event": "exited",
                    "reason_code": reason,
                    "fields": { "exit_code": 101 },
                })
                .to_string(),
            )
            .await
            .unwrap();

            runtime.initialize_session(&state).await.unwrap();
            let events = state
                .storage
                .store
                .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
                .await
                .unwrap();
            let events = events["events"].as_array().unwrap();
            assert_eq!(events.len(), 1 + expected_restarts);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["level"] == "INFO")
                    .count(),
                expected_restarts
            );
            assert!(
                events
                    .iter()
                    .any(|event| event["type"] == "FN_EVENT_RUNTIME_ABNORMAL_EXIT"
                        && event["payload"]["exit_code"] == 101)
            );
        }
    }

    #[tokio::test]
    async fn legacy_stale_exit_is_normalized_before_event_filters() {
        let (_directory, state) = runtime_test_state().await;
        for (instance, reason) in [
            ("stale", "stale_running_session"),
            ("observed", "unexpected_exit"),
        ] {
            assert!(
                publish_runtime_event(
                    &state,
                    RuntimeEventInput {
                        happened_at: time_utils::now_iso(),
                        event_type: "FN_EVENT_RUNTIME_ABNORMAL_EXIT",
                        level: "ERROR",
                        component: "management".to_string(),
                        payload: json!({ "incident_id": instance, "reason_code": reason }),
                    },
                )
                .await
                .unwrap()
            );
        }
        let store = &state.storage.store;
        let all = store
            .list_system_events(1, 10, "", None, None, None)
            .await
            .unwrap();
        assert_eq!(all["total"], 2);
        assert!(all["events"].as_array().unwrap().iter().any(|event| {
            event["payload"]["reason_code"] == "stale_running_session"
                && event["type"] == "FN_EVENT_RUNTIME_RESTARTED"
                && event["level"] == "INFO"
        }));
        for (event_type, level, reason) in [
            ("FN_EVENT_RUNTIME_ABNORMAL_EXIT", "ERROR", "unexpected_exit"),
            (
                "FN_EVENT_RUNTIME_RESTARTED",
                "INFO",
                "stale_running_session",
            ),
        ] {
            let page = store
                .list_system_events(
                    1,
                    10,
                    "",
                    Some(event_type),
                    Some(level),
                    Some("RUNTIME_MONITOR"),
                )
                .await
                .unwrap();
            assert_eq!(page["total"], 1);
            assert_eq!(page["events"][0]["payload"]["reason_code"], reason);
        }
    }

    #[tokio::test]
    async fn stale_running_session_reports_restart_and_preserves_confirmed_exit() {
        let (_directory, state) = runtime_test_state().await;
        state
            .storage
            .store
            .set_string_value_with_optional_ttl(
                SESSION_KEY,
                &serde_json::to_string(&json!({
                    "instance_id": "previous",
                    "state": "running",
                    "heartbeat_at": "2026-01-01T00:00:00.000Z",
                }))
                .unwrap(),
                None,
            )
            .await
            .unwrap();

        state
            .runtime_health
            .initialize_session(&state)
            .await
            .unwrap();
        let starting_session = state
            .storage
            .store
            .get_string_value(SESSION_KEY)
            .await
            .unwrap()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap();
        assert_eq!(
            starting_session.get("state").and_then(Value::as_str),
            Some("starting")
        );
        let session_ttl = state.storage.store.ttl_seconds(SESSION_KEY).await.unwrap();
        assert_eq!(session_ttl, -1);
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(1));
        assert_eq!(
            events.pointer("/events/0/type").and_then(Value::as_str),
            Some("FN_EVENT_RUNTIME_RESTARTED")
        );
        assert_eq!(events["events"][0]["level"], "INFO");
        assert_eq!(
            events["events"][0]["payload"]["reason_code"],
            "stale_running_session"
        );
        assert_eq!(
            events["events"][0]["payload"]["last_heartbeat_at"],
            "2026-01-01T00:00:00.000Z"
        );

        let hints = &state.runtime_health.inner.supervisor_events_dir;
        tokio::fs::create_dir_all(hints).await.unwrap();
        tokio::fs::write(
            hints.join("management-exit.json"),
            br#"{"component":"management","event":"exited","reason_code":"unexpected_exit","fields":{"exit_code":101}}"#,
        )
        .await
        .unwrap();
        state
            .runtime_health
            .import_supervisor_hints(&state, None)
            .await;
        state
            .runtime_health
            .import_supervisor_hints(&state, None)
            .await;

        let events = state
            .storage
            .store
            .list_system_events(
                1,
                10,
                "",
                Some("FN_EVENT_RUNTIME_ABNORMAL_EXIT"),
                None,
                Some("RUNTIME_MONITOR"),
            )
            .await
            .unwrap();
        assert_eq!(events["total"], 1);
        assert_eq!(events["events"][0]["level"], "ERROR");
        assert_eq!(events["events"][0]["payload"]["exit_code"], 101);

        state
            .runtime_health
            .mark_session_ready(&state)
            .await
            .unwrap();
        let running_session = state
            .storage
            .store
            .get_string_value(SESSION_KEY)
            .await
            .unwrap()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap();
        assert_eq!(
            running_session.get("state").and_then(Value::as_str),
            Some("running")
        );

        state.storage.store.clear_system_events().await.unwrap();
        state
            .runtime_health
            .persist_session(&state, "stopped")
            .await
            .unwrap();
        let stopped_session_ttl = state.storage.store.ttl_seconds(SESSION_KEY).await.unwrap();
        assert!(stopped_session_ttl > 0 && stopped_session_ttl <= RUNTIME_STATE_TTL_SECONDS);
        state
            .runtime_health
            .initialize_session(&state)
            .await
            .unwrap();
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(0));
    }

    #[tokio::test]
    async fn scheduler_gap_enters_recovery_and_forces_a_fresh_gateway_generation() {
        let (_directory, state) = runtime_test_state().await;
        state.set_gateway_config_synced(true);

        state
            .runtime_health
            .begin_resume_recovery(&state, RESUME_GAP + Duration::from_secs(1));

        assert!(state.runtime_health.recovery_active());
        assert!(!state.gateway_config_synced());
        assert!(
            state
                .runtime_health
                .inner
                .recovery_until_ms
                .load(Ordering::Acquire)
                >= time_utils::now_ms() + RESUME_RECOVERY_GRACE.as_millis() as i64 - 1_000
        );
    }

    #[tokio::test]
    async fn resume_recovery_does_not_erase_an_existing_incident() {
        let (_directory, state) = runtime_test_state().await;
        {
            let mut trackers = state.runtime_health.inner.trackers.lock().await;
            let tracker = trackers.get_mut("storage").unwrap();
            tracker.health.status = HealthStatus::Unhealthy;
            tracker.health.consecutive_failures = 9;
            tracker.incident = Some(Incident {
                id: "existing-incident".to_string(),
                started_at_ms: 42,
            });
        }

        state
            .runtime_health
            .apply_probe_maybe_recovering(
                &state,
                "storage",
                ProbeResult {
                    ok: false,
                    reason_code: "sqlite_ping_failed",
                    metadata: ProbeMetadata::default(),
                },
                "2026-08-21T00:00:00.000Z",
                true,
            )
            .await;

        let trackers = state.runtime_health.inner.trackers.lock().await;
        let tracker = trackers.get("storage").unwrap();
        assert_eq!(tracker.health.status, HealthStatus::Unhealthy);
        assert_eq!(tracker.health.consecutive_failures, 0);
        assert_eq!(tracker.incident.as_ref().unwrap().id, "existing-incident");
    }

    #[tokio::test]
    async fn interrupted_starting_session_is_not_reported_as_an_abnormal_exit() {
        let (_directory, state) = runtime_test_state().await;
        state
            .storage
            .store
            .set_string_value(
                SESSION_KEY,
                &serde_json::to_string(&json!({
                    "instance_id": "interrupted-start",
                    "state": "starting",
                    "heartbeat_at": "2026-01-01T00:00:00.000Z",
                }))
                .unwrap(),
            )
            .await
            .unwrap();

        state
            .runtime_health
            .initialize_session(&state)
            .await
            .unwrap();

        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(0));
    }

    #[tokio::test]
    async fn supervisor_exit_hint_is_imported_once_with_exit_code() {
        let (_directory, state) = runtime_test_state().await;
        let hints = state.runtime_health.inner.supervisor_events_dir.clone();
        tokio::fs::create_dir_all(&hints).await.unwrap();
        let hint = hints.join("001-gateway-exit.json");
        tokio::fs::write(
            &hint,
            serde_json::to_vec(&json!({
                "component": "gateway_process",
                "event": "exited",
                "reason_code": "unexpected_exit",
                "fields": { "exit_code": 17, "signal": null },
            }))
            .unwrap(),
        )
        .await
        .unwrap();

        state
            .runtime_health
            .import_supervisor_hints(&state, None)
            .await;
        assert!(!tokio::fs::try_exists(&hint).await.unwrap());
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(1));
        assert_eq!(
            events.pointer("/events/0/type").and_then(Value::as_str),
            Some("FN_EVENT_RUNTIME_ABNORMAL_EXIT")
        );
        assert_eq!(
            events
                .pointer("/events/0/payload/exit_code")
                .and_then(Value::as_i64),
            Some(17)
        );
    }

    #[tokio::test]
    async fn supervisor_temporary_hints_are_not_imported_and_are_count_bounded() {
        let (_directory, state) = runtime_test_state().await;
        let hints = state.runtime_health.inner.supervisor_events_dir.clone();
        tokio::fs::create_dir_all(&hints).await.unwrap();
        for index in 0..MAX_SUPERVISOR_TEMP_FILES + 8 {
            tokio::fs::write(
                hints.join(format!(".hint-{index:03}.tmp")),
                br#"{"component":"management","event":"exited"}"#,
            )
            .await
            .unwrap();
        }

        state
            .runtime_health
            .import_supervisor_hints(&state, None)
            .await;
        let mut reader = tokio::fs::read_dir(&hints).await.unwrap();
        let mut temporary_count = 0;
        while let Some(entry) = reader.next_entry().await.unwrap() {
            if entry.path().extension().and_then(|value| value.to_str()) == Some("tmp") {
                temporary_count += 1;
            }
        }
        assert_eq!(temporary_count, MAX_SUPERVISOR_TEMP_FILES);
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(0));
    }

    #[tokio::test]
    async fn expected_lifecycle_changes_do_not_create_events_or_pending_notifications() {
        let (_directory, state) = runtime_test_state().await;
        for (event, component, reason) in [
            ("FN_EVENT_RUNTIME_STARTED", "management", "process_start"),
            (
                "FN_EVENT_RUNTIME_STOPPED",
                "management",
                "graceful_shutdown",
            ),
            (
                "FN_EVENT_RUNTIME_STARTED",
                "gateway_process",
                "instance_observed",
            ),
            (
                "FN_EVENT_RUNTIME_RESTARTED",
                "gateway_process",
                "platform_start",
            ),
        ] {
            state
                .runtime_health
                .publish_lifecycle(
                    &state,
                    event,
                    "INFO",
                    component,
                    reason,
                    Some("expected-instance"),
                )
                .await;
        }
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events["total"], 0);
        assert!(
            state
                .runtime_health
                .inner
                .pending_events
                .lock()
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn normal_monitor_start_and_shutdown_leave_no_lifecycle_events() {
        let (_directory, state) = runtime_test_state().await;
        start_runtime_monitor(state.clone()).await.unwrap();
        state
            .runtime_health
            .mark_session_ready(&state)
            .await
            .unwrap();
        state.shutdown.cancel();
        state
            .runtime_health
            .wait_stopped(Duration::from_secs(5))
            .await;
        assert!(
            state
                .runtime_health
                .inner
                .monitor_stopped
                .load(Ordering::Acquire)
        );
        let session: Value = serde_json::from_str(
            &state
                .storage
                .store
                .get_string_value(SESSION_KEY)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(session["state"], "stopped");
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events["total"], 0);
    }

    #[tokio::test]
    async fn clean_application_restart_resets_gateway_baseline_but_later_crash_is_reported() {
        let (_directory, state) = runtime_test_state().await;
        let runtime = &state.runtime_health;
        runtime.persist_session(&state, "stopped").await.unwrap();
        state
            .storage
            .store
            .set_string_value_with_optional_ttl(
                GATEWAY_INSTANCE_KEY,
                "before-update",
                Some(RUNTIME_STATE_TTL_SECONDS),
            )
            .await
            .unwrap();
        runtime.initialize_session(&state).await.unwrap();
        // Simulate interruption before the first probe, then a fresh startup.
        // The retired instance must not return from durable storage on retry.
        let runtime = RuntimeHealth::new(&state.settings.data_dir, "test").unwrap();
        runtime.initialize_session(&state).await.unwrap();
        for instance in ["after-update", "after-update", "unexpected-replacement"] {
            runtime
                .inner
                .trackers
                .lock()
                .await
                .get_mut("gateway_process")
                .unwrap()
                .health
                .instance_id = Some(instance.to_string());
            runtime.observe_gateway_instance(&state).await;
            let events = state
                .storage
                .store
                .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
                .await
                .unwrap();
            if instance == "after-update" {
                assert_eq!(events["total"], 0);
            } else {
                assert_eq!(events["total"], 1);
                assert_eq!(events["events"][0]["type"], "FN_EVENT_RUNTIME_RESTARTED");
                assert_eq!(events["events"][0]["level"], "WARN");
            }
            assert_eq!(
                state
                    .storage
                    .store
                    .get_string_value(GATEWAY_INSTANCE_KEY)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(instance)
            );
        }
    }

    #[tokio::test]
    async fn gateway_instance_change_emits_one_restart_event() {
        let (_directory, state) = runtime_test_state().await;
        *state
            .runtime_health
            .inner
            .seen_gateway_instance
            .lock()
            .await = Some("old-instance".to_string());
        state
            .runtime_health
            .inner
            .trackers
            .lock()
            .await
            .get_mut("gateway_process")
            .unwrap()
            .health
            .instance_id = Some("new-instance".to_string());

        state.runtime_health.observe_gateway_instance(&state).await;
        state.runtime_health.observe_gateway_instance(&state).await;
        let instance_ttl = state
            .storage
            .store
            .ttl_seconds(GATEWAY_INSTANCE_KEY)
            .await
            .unwrap();
        assert!(instance_ttl > 0 && instance_ttl <= RUNTIME_STATE_TTL_SECONDS);
        let events = state
            .storage
            .store
            .list_system_events(1, 10, "", None, None, Some("RUNTIME_MONITOR"))
            .await
            .unwrap();
        assert_eq!(events.get("total").and_then(Value::as_i64), Some(1));
        assert_eq!(
            events.pointer("/events/0/type").and_then(Value::as_str),
            Some("FN_EVENT_RUNTIME_RESTARTED")
        );
    }

    #[test]
    fn panic_hook_captures_and_redacts_unhandled_panic() {
        const CHILD_ENV: &str = "FN_KNOCK_RUST_CRASH_TEST_CHILD";
        const DIRECTORY_ENV: &str = "FN_KNOCK_RUST_CRASH_TEST_DIR";
        if std::env::var(CHILD_ENV).as_deref() == Ok("1") {
            let directory = PathBuf::from(std::env::var(DIRECTORY_ENV).unwrap());
            install_panic_hook(&directory);
            panic!("token=rust-crash-canary at /Users/example/project/main.rs:42");
        }

        let directory = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("runtime_health::tests::panic_hook_captures_and_redacts_unhandled_panic")
            .arg("--nocapture")
            .env(CHILD_ENV, "1")
            .env(DIRECTORY_ENV, directory.path())
            .status()
            .unwrap();
        assert!(!status.success());
        let crash =
            std::fs::read_to_string(directory.path().join("runtime/logs/management-crash.log"))
                .unwrap();
        assert!(!crash.contains("rust-crash-canary"));
        assert!(!crash.contains("/Users/example"));
        assert!(crash.contains("panic=[redacted]"));
    }
}
