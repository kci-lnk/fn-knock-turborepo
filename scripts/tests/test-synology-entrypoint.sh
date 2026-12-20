#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ENTRYPOINT="${ROOT_DIR}/apps/fn-knock-synology/package/bin/fn-knock-entrypoint"
WORK_DIR="$(mktemp -d "${ROOT_DIR}/dist/synology-entrypoint-test.XXXXXX")"
APP_HOME="${WORK_DIR}/target"
DATA_DIR="${WORK_DIR}/var"
LOG_FILE="${WORK_DIR}/entrypoint.log"
SUPERVISOR_PID=""
GATEWAY_PID=""
MANAGEMENT_PID=""

process_is_alive() {
  local pid="$1"
  kill -0 "${pid}" 2>/dev/null
}

process_cmdline_contains() {
  local pid="$1" expected="$2"
  if [ -r "/proc/${pid}/cmdline" ]; then
    tr '\000' ' ' < "/proc/${pid}/cmdline" | grep -Fq "${expected}"
  else
    ps -o command= -p "${pid}" 2>/dev/null | grep -Fq "${expected}"
  fi
}

terminate_if_running() {
  local pid="${1:-}"
  if [ -n "${pid}" ] && process_is_alive "${pid}"; then
    kill -TERM "${pid}" 2>/dev/null || true
  fi
}

cleanup() {
  trap - EXIT INT TERM
  terminate_if_running "${SUPERVISOR_PID}"
  terminate_if_running "${MANAGEMENT_PID}"
  terminate_if_running "${GATEWAY_PID}"
  [ -n "${SUPERVISOR_PID}" ] && wait "${SUPERVISOR_PID}" 2>/dev/null || true
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT INT TERM

fail() {
  printf '[test-synology-entrypoint] ERROR: %s\n' "$*" >&2
  if [ -f "${LOG_FILE}" ]; then
    sed -n '1,160p' "${LOG_FILE}" >&2
  fi
  exit 1
}

read_running_pid() {
  local path="$1"
  local label="$2"
  local pid

  [ -s "${path}" ] || fail "${label} PID file was not created"
  pid="$(tr -d '\r\n' < "${path}")"
  case "${pid}" in
    ''|*[!0-9]*) fail "${label} PID file is invalid: ${pid:-<empty>}" ;;
  esac
  process_is_alive "${pid}" || fail "${label} process ${pid} is not running"
  printf '%s\n' "${pid}"
}

wait_for_processes_started() {
  local attempts=0
  while [ "${attempts}" -lt 80 ]; do
    if grep -Fq '[fn-knock] service processes started; waiting for application readiness' "${LOG_FILE}" 2>/dev/null; then
      return 0
    fi
    process_is_alive "${SUPERVISOR_PID}" || fail 'entrypoint exited before reporting child startup'
    attempts=$((attempts + 1))
    sleep 0.1
  done
  fail 'entrypoint did not report child startup within 8 seconds'
}

wait_for_application_ready() {
  local attempts=0
  while [ "${attempts}" -lt 40 ]; do
    if grep -Fq '[fn-knock] services are ready' "${LOG_FILE}" 2>/dev/null; then
      return 0
    fi
    process_is_alive "${SUPERVISOR_PID}" || fail 'entrypoint exited before application readiness'
    attempts=$((attempts + 1))
    sleep 0.1
  done
  fail 'entrypoint did not report marker-backed readiness'
}

wait_for_exit() {
  local pid="$1"
  local label="$2"
  local attempts=0
  while process_is_alive "${pid}" && [ "${attempts}" -lt 80 ]; do
    attempts=$((attempts + 1))
    sleep 0.1
  done
  ! process_is_alive "${pid}" || fail "${label} process ${pid} did not stop"
}

mkdir -p \
  "${APP_HOME}/bin" \
  "${APP_HOME}/ui/www" \
  "${APP_HOME}/server-auth-view/dist" \
  "${APP_HOME}/server/server-admin/resources" \
  "${DATA_DIR}"
: > "${APP_HOME}/server/server-admin/resources/acmesh.zip"

cat > "${WORK_DIR}/fake-service" <<'SH'
#!/bin/sh
trap 'exit 0' INT TERM
while :; do
  sleep 1
done
SH
chmod 755 "${WORK_DIR}/fake-service"
cp "${WORK_DIR}/fake-service" "${APP_HOME}/bin/go-reauth-proxy"
cp "${WORK_DIR}/fake-service" "${APP_HOME}/bin/server-admin-rs"

FN_KNOCK_APP_HOME="${APP_HOME}" \
FN_KNOCK_DATA_DIR="${DATA_DIR}" \
FN_KNOCK_GATEWAY_CONFIG_DIR="${DATA_DIR}/gateway" \
  bash "${ENTRYPOINT}" > "${LOG_FILE}" 2>&1 &
SUPERVISOR_PID=$!

wait_for_processes_started
if grep -Fq '[fn-knock] services are ready' "${LOG_FILE}"; then
  fail 'entrypoint reported application readiness from process liveness alone'
fi
GATEWAY_PID="$(read_running_pid "${DATA_DIR}/runtime/pids/gateway.pid" 'gateway')"
MANAGEMENT_PID="$(read_running_pid "${DATA_DIR}/runtime/pids/management.pid" 'management')"
process_cmdline_contains "${MANAGEMENT_PID}" 'server-admin-rs' || \
  fail 'management PID does not identify the native backend process'
[ "$(cat "${DATA_DIR}/fn-knock.pid")" = "${SUPERVISOR_PID}" ] || \
  fail 'entrypoint did not register its actual supervisor PID'
: > "${DATA_DIR}/runtime.ready"
wait_for_application_ready

kill -TERM "${SUPERVISOR_PID}"
set +e
wait "${SUPERVISOR_PID}"
exit_status=$?
set -e
SUPERVISOR_PID=""

[ "${exit_status}" -eq 0 ] || fail "entrypoint exited with status ${exit_status} after SIGTERM"
wait_for_exit "${GATEWAY_PID}" 'gateway'
wait_for_exit "${MANAGEMENT_PID}" 'management'
[ ! -e "${DATA_DIR}/runtime/pids/gateway.pid" ] || fail 'gateway PID file remained after shutdown'
[ ! -e "${DATA_DIR}/runtime/pids/management.pid" ] || fail 'management PID file remained after shutdown'
[ ! -e "${DATA_DIR}/fn-knock.pid" ] || fail 'supervisor PID file remained after shutdown'
[ ! -e "${DATA_DIR}/runtime.ready" ] || fail 'readiness marker remained after shutdown'
grep -Fq '"event":"stop_requested"' "${DATA_DIR}/runtime/logs/supervisor.jsonl" || \
  fail 'supervisor stop event was not recorded'
if grep -Eq 'unbound variable|missing argument to .?-exec|no terminating' "${LOG_FILE}"; then
  fail 'entrypoint log contains a shell or find execution error'
fi

printf '[test-synology-entrypoint] real entrypoint startup, PID tracking, and shutdown passed\n'

# Real supervisor with deterministic child exits. A retry must replace both
# children without changing DSM's supervisor PID or publishing readiness early.
cat > "${APP_HOME}/bin/server-admin-rs" <<'SH'
#!/bin/sh
printf '%s %s\n' "$FN_KNOCK_START_TIMEOUT_SECONDS" "$FN_KNOCK_SYNOLOGY_START_TIMEOUT_SECONDS" >> "$DATA_DIR/attempts"
case "$TEST_MODE" in
  after_ready)
    touch "$FN_KNOCK_READY_FILE"
    sleep 2
    exit 75
    ;;
  permanent) exit 1 ;;
  temporary) exit 75 ;;
  recover)
    [ "$(wc -l < "$DATA_DIR/attempts")" -gt 1 ] || exit 75
    touch "$FN_KNOCK_READY_FILE"
    ;;
esac
trap 'exit 0' TERM
while :; do sleep 0.1; done
SH

launch_fixture() {
  rm -f "${DATA_DIR}/attempts" "${DATA_DIR}/runtime/logs/supervisor.jsonl"
  TEST_MODE="$1" FN_KNOCK_START_TIMEOUT_SECONDS="${2:-600}" FN_KNOCK_APP_HOME="${APP_HOME}" FN_KNOCK_DATA_DIR="${DATA_DIR}" \
    bash "${ENTRYPOINT}" > "${LOG_FILE}" 2>&1 &
  SUPERVISOR_PID=$!
}
wait_for_log() {
  local n=0
  until grep -Fq "$1" "${LOG_FILE}"; do
    process_is_alive "${SUPERVISOR_PID}" || fail "supervisor exited before $1"
    n=$((n + 1))
    [ "$n" -lt 160 ] || fail "timeout waiting for $1"
    sleep 0.1
  done
}

launch_fixture recover
wait_for_log 'retrying startup'
[ ! -e "${DATA_DIR}/runtime.ready" ] || fail 'published readiness during backoff'
[ ! -e "${DATA_DIR}/runtime/pids/gateway.pid" ] || fail 'stale gateway during retry'
wait_for_log 'services are ready'
[ "$(cat "${DATA_DIR}/fn-knock.pid")" = "${SUPERVISOR_PID}" ] || fail 'supervisor changed across retry'
awk 'NR==1 && ($1>480 || $1<450) {exit 1} $1!=$2 || $1>600 {exit 1} END {if(NR!=2) exit 1}' "${DATA_DIR}/attempts" || fail 'children have inconsistent startup budgets'
kill -TERM "${SUPERVISOR_PID}"
wait "${SUPERVISOR_PID}"
SUPERVISOR_PID=""

launch_fixture permanent
if wait "${SUPERVISOR_PID}"; then fail 'permanent startup error succeeded'; fi
SUPERVISOR_PID=""
[ "$(wc -l < "${DATA_DIR}/attempts")" -eq 1 ] || fail 'retried permanent failure'

launch_fixture temporary
wait_for_log 'retrying startup'
kill -TERM "${SUPERVISOR_PID}"
wait "${SUPERVISOR_PID}"
SUPERVISOR_PID=""
[ ! -e "${DATA_DIR}/fn-knock.pid" ] || fail 'supervisor left PID after backoff stop'
[ "$(wc -l < "${DATA_DIR}/attempts")" -eq 1 ] || fail 'restarted after stop request'
printf '[test-synology-entrypoint] transient recovery, permanent failure and stop during backoff passed\n'

for scenario in after_ready short_budget retry_limit; do
  expected=1
  case "$scenario" in
    after_ready) launch_fixture after_ready ;;
    short_budget) launch_fixture temporary 32 ;;
    retry_limit) launch_fixture temporary; expected=3 ;;
  esac
  if wait "${SUPERVISOR_PID}"; then fail "$scenario unexpectedly succeeded"; fi
  SUPERVISOR_PID=""
  [ "$(wc -l < "${DATA_DIR}/attempts")" -eq "$expected" ] || fail "$scenario wrong attempt count"
  [ ! -e "${DATA_DIR}/runtime.ready" ] || fail "$scenario left stale readiness"
  [ ! -e "${DATA_DIR}/fn-knock.pid" ] || fail "$scenario left stale supervisor PID"
done
printf '[test-synology-entrypoint] readiness boundary, remaining time and retry cap passed\n'

# Both processes can remain alive without ever reporting readiness.
launch_fixture stalled 4
wait_for_log 'timed out before readiness'
if wait "${SUPERVISOR_PID}"; then fail 'stalled attempt unexpectedly succeeded'; fi
SUPERVISOR_PID=""
grep -Fq '"reason_code":"readiness_timeout"' "${DATA_DIR}/runtime/logs/supervisor.jsonl" || fail 'missing timeout diagnostic'
[ ! -e "${DATA_DIR}/runtime/pids/management.pid" ] || fail 'stalled backend PID left behind'
[ ! -e "${DATA_DIR}/runtime/pids/gateway.pid" ] || fail 'stalled gateway PID left behind'

# An early gateway exit must not rely on the backend having a PID yet.
cat > "${APP_HOME}/bin/go-reauth-proxy" <<'SH'
#!/bin/sh
if [ ! -e "$FN_KNOCK_DATA_DIR/gateway-attempt" ]; then
  touch "$FN_KNOCK_DATA_DIR/gateway-attempt"
  exit 1
fi
trap 'exit 0' TERM
while :; do sleep 0.1; done
SH
launch_fixture stalled
wait_for_log 'retrying startup'
[ ! -e "${DATA_DIR}/attempts" ] || fail 'backend started before gateway recovered'
wait_for_log 'service processes started'
touch "${DATA_DIR}/runtime.ready"
wait_for_log 'services are ready'
kill -TERM "${SUPERVISOR_PID}"
wait "${SUPERVISOR_PID}"
SUPERVISOR_PID=""
printf '[test-synology-entrypoint] stalled startup cleanup and early gateway recovery passed\n'
