#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/fn-knock-fpk-test.XXXXXX")"
SOURCE_DIR="${WORK_DIR}/source"
ARTIFACTS_DIR="${WORK_DIR}/artifacts"
RUNTIME_DIR="${ARTIFACTS_DIR}/runtime"
RUST_DIR="${ARTIFACTS_DIR}/fpk-rust-backends"
FNPACK_BIN="${WORK_DIR}/fnpack"
VERSION="$(jq -r '.version' "${ROOT_DIR}/version.json")"

cleanup() {
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

fail() {
  printf '[test-fpk-staging] ERROR: %s\n' "$*" >&2
  exit 1
}

make_elf() {
  local path="$1"
  local machine="$2"
  mkdir -p "$(dirname "${path}")"
  {
    printf '\177ELF\002\001\001\000'
    dd if=/dev/zero bs=1 count=8 2>/dev/null
    printf '\002\000'
    case "${machine}" in
      amd64) printf '\076\000' ;;
      arm64) printf '\267\000' ;;
      *) fail "unknown fake ELF architecture: ${machine}" ;;
    esac
    dd if=/dev/zero bs=1 count=44 2>/dev/null
  } > "${path}"
  chmod 755 "${path}"
}

expect_failure() {
  local expected="$1"
  shift
  local output
  if output="$("$@" 2>&1)"; then
    fail "command unexpectedly succeeded: $*"
  fi
  printf '%s\n' "${output}" | grep -Fq "${expected}" || \
    fail "failure did not contain '${expected}': ${output}"
}

mkdir -p \
  "${SOURCE_DIR}/cmd" \
  "${SOURCE_DIR}/app/ui" \
  "${RUNTIME_DIR}/ui/www/assets/v${VERSION}" \
  "${RUNTIME_DIR}/server-auth-view/dist" \
  "${RUNTIME_DIR}/server/server-admin/resources" \
  "${RUNTIME_DIR}/server" \
  "${RUST_DIR}"
printf 'appname=fn-knock\nversion=%s\nplatform=x86\n' "${VERSION}" > "${SOURCE_DIR}/manifest"
printf '#!/bin/sh\nexit 0\n' > "${SOURCE_DIR}/cmd/main"
printf '#!/bin/sh\nexit 0\n' > "${SOURCE_DIR}/app/ui/index.cgi"
printf '<html>admin</html>\n' > "${RUNTIME_DIR}/ui/www/index.html"
printf 'entry\n' > "${RUNTIME_DIR}/ui/www/assets/v${VERSION}/entry.js"
printf 'admin-gzip\n' > "${RUNTIME_DIR}/ui/www/index.html.gz"
printf 'admin-brotli\n' > "${RUNTIME_DIR}/ui/www/index.html.br"
printf '<html>auth</html>\n' > "${RUNTIME_DIR}/server-auth-view/dist/index.html"
printf 'auth-gzip\n' > "${RUNTIME_DIR}/server-auth-view/dist/index.html.gz"
printf 'auth-brotli\n' > "${RUNTIME_DIR}/server-auth-view/dist/index.html.br"
printf 'fixture\n' > "${RUNTIME_DIR}/server/server-admin/resources/acmesh.zip"
chmod 755 "${SOURCE_DIR}/cmd/main" "${SOURCE_DIR}/app/ui/index.cgi"
printf 'finder metadata\n' > "${SOURCE_DIR}/app/.DS_Store"

make_elf "${RUNTIME_DIR}/server/go-reauth-proxy-linux-amd64" amd64
make_elf "${RUNTIME_DIR}/server/go-reauth-proxy-linux-arm64" arm64
make_elf "${RUST_DIR}/server-admin-rs-linux-amd64" amd64
make_elf "${RUST_DIR}/server-admin-rs-linux-arm64" arm64

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=FPK-Test/ \
  -keyout "${WORK_DIR}/developer.key" -out "${WORK_DIR}/developer.crt" 2>/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=Wrong-FPK-Test/ \
  -keyout "${WORK_DIR}/wrong.key" -out "${WORK_DIR}/wrong.crt" 2>/dev/null

cat > "${FNPACK_BIN}" <<'FNPACK'
#!/bin/bash
set -euo pipefail
if [ "${FAKE_FNPACK_PLATFORM:-}" = "wrong" ]; then
  sed -i.bak 's/^platform=.*/platform=wrong/' manifest
fi
if [ "${FAKE_FNPACK_EXTRA_GATEWAY:-0}" = "1" ]; then
  cp app/server/server-admin-rs app/server/go-reauth-proxy-linux-extra
fi
tar -czf app.tgz -C app .
if [ "${FAKE_FNPACK_UNSIGNED:-0}" = "1" ]; then
  tar -czf fn-knock.fpk manifest app.tgz
  exit 0
fi
test "$1" = build
test "$4" = --key
test "$6" = --cert
python3 - "$5" "$7" <<'PYTHON'
import base64
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile

key, cert = sys.argv[1:]
paths = [Path("manifest"), Path("app.tgz")]
index = json.dumps({"version": 1, "hash": "sha256", "files": [
    {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
    for path in paths
]}).encode()
der = subprocess.check_output(["openssl", "x509", "-in", cert, "-outform", "DER"])
fingerprint = hashlib.sha256(der).hexdigest()
signed = b"FNPACK-SIGNATURE-V1\n" + fingerprint.encode() + b"\n" + index
signature = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", key], input=signed)
metadata = {
    "developer.crt": Path(cert).read_bytes(),
    "checksums.json": index,
    "signature.json": json.dumps({
        "version": 1, "algorithm": "RSA-SHA256",
        "certificate_sha256": fingerprint, "signature": base64.b64encode(signature).decode(),
    }).encode(),
}
if Path("manifest").read_text().startswith("appname=fn-knock-lite\n"):
    app = "fn-knock-lite"
else:
    app = "fn-knock"
with tarfile.open(f"{app}.fpk", "w:gz") as archive:
    for path in paths:
        archive.add(path)
    for name, data in metadata.items():
        member = tarfile.TarInfo(f"META-INF/{name}")
        member.size = len(data)
        archive.addfile(member, io.BytesIO(data))
PYTHON
FNPACK
chmod 755 "${FNPACK_BIN}"

run_fpk() {
  FN_KNOCK_ARTIFACTS_DIR="${ARTIFACTS_DIR}" \
  FN_KNOCK_PREPARED_RUNTIME_DIR="${RUNTIME_DIR}" \
  FN_KNOCK_PREPARED_FPK_RUST_BACKEND_DIR="${RUST_DIR}" \
  FN_KNOCK_FPK_SOURCE_DIR="${SOURCE_DIR}" \
  FN_KNOCK_FPK_OUTPUT_DIR="${ARTIFACTS_DIR}/fpk" \
  FN_KNOCK_FNPACK_BIN="${FNPACK_BIN}" \
  FN_KNOCK_FPK_CERT="${WORK_DIR}/developer.crt" \
  FN_KNOCK_FPK_KEY="${TEST_FPK_KEY:-${WORK_DIR}/developer.key}" \
    bash "${ROOT_DIR}/scripts/fn-knock-package-fpk.sh"
}

run_fpk_wrong_platform() {
  FAKE_FNPACK_PLATFORM=wrong run_fpk
}

run_fpk_with_extra_gateway() {
  FAKE_FNPACK_EXTRA_GATEWAY=1 run_fpk
}

run_fpk >/dev/null
[ -s "${ARTIFACTS_DIR}/fpk/fn-knock-${VERSION}-fnos-amd64.fpk" ] || fail "amd64 FPK is missing"
[ -s "${ARTIFACTS_DIR}/fpk/fn-knock-${VERSION}-fnos-arm64.fpk" ] || fail "arm64 FPK is missing"
payload_listing="$({
  tar -xOzf "${ARTIFACTS_DIR}/fpk/fn-knock-${VERSION}-fnos-amd64.fpk" app.tgz |
    tar -tzf -
})"
printf '%s\n' "${payload_listing}" | grep -Eq '(^|/)ui/www/index\.html\.br$' || \
  fail "amd64 FPK is missing the admin Brotli sidecar"
printf '%s\n' "${payload_listing}" | grep -Eq '(^|/)server-auth-view/dist/index\.html\.br$' || \
  fail "amd64 FPK is missing the auth Brotli sidecar"
if printf '%s\n' "${payload_listing}" | grep -Eq '\.gz$'; then
  fail "FPK must omit redundant gzip web sidecars"
fi
if printf '%s\n' "${payload_listing}" | grep -Eq '(^|/)\.DS_Store$|(^|/)\._'; then
  fail "FPK must omit macOS metadata files"
fi

signed="${ARTIFACTS_DIR}/fpk/fn-knock-${VERSION}-fnos-amd64.fpk"
expect_failure "FPK signer differs" python3 "${ROOT_DIR}/scripts/verify-fpk.py" \
  --cert "${WORK_DIR}/wrong.crt" "${signed}"
python3 - "${signed}" "${WORK_DIR}/tampered.fpk" <<'PYTHON'
import io
import sys
import tarfile
with tarfile.open(sys.argv[1], "r:gz") as trusted, tarfile.open(sys.argv[2], "w:gz") as altered:
    for member in trusted:
        data = trusted.extractfile(member).read()
        if member.name == "app.tgz":
            data = b"x" + data[1:]
        altered.addfile(member, io.BytesIO(data))
PYTHON
expect_failure "signed FPK file mismatch: app.tgz" python3 "${ROOT_DIR}/scripts/verify-fpk.py" \
  --cert "${WORK_DIR}/developer.crt" "${WORK_DIR}/tampered.fpk"

sed -i.bak 's/^appname=fn-knock$/appname=fn-knock-lite/' "${SOURCE_DIR}/manifest"
FN_KNOCK_APP_NAME=fn-knock-lite run_fpk >/dev/null
for arch in amd64 arm64; do
  test -s "${ARTIFACTS_DIR}/fpk/fn-knock-lite-${VERSION}-fnos-${arch}.fpk"
  test -s "${ARTIFACTS_DIR}/fpk/fn-knock-${VERSION}-fnos-${arch}.fpk"
done
mv "${SOURCE_DIR}/manifest.bak" "${SOURCE_DIR}/manifest"

TEST_FPK_KEY="${WORK_DIR}/missing.key" expect_failure "FPK signing requires" run_fpk
FAKE_FNPACK_UNSIGNED=1 expect_failure "missing FPK signature metadata" run_fpk
expect_failure "unexpected FPK platform" run_fpk_wrong_platform
expect_failure \
  "contains gateways for more than one architecture" \
  run_fpk_with_extra_gateway

make_elf "${RUNTIME_DIR}/server/go-reauth-proxy-linux-arm64" amd64
expect_failure "is not Linux arm64" run_fpk

printf '[test-fpk-staging] all staging tests passed\n'
