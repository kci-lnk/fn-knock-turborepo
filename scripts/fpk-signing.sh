# Shared by local deployment and the release packager.
FNPACK_BIN="${FN_KNOCK_FNPACK_BIN:-fnpack}"
FPK_CERT="${FN_KNOCK_FPK_CERT:-${HOME}/Local/fnos-key/developer.crt}"
FPK_KEY="${FN_KNOCK_FPK_KEY:-${HOME}/Local/fnos-key/developer.key}"

verify_signed_fpk() {
  python3 "${ROOT_DIR}/scripts/verify-fpk.py" --cert "${FPK_CERT}" "$@"
}

check_fpk_signing() {
  local command
  for command in "${FNPACK_BIN}" python3 openssl; do
    command -v "${command}" >/dev/null || {
      echo "FPK signing requires ${command}" >&2
      return 1
    }
  done
  if [ ! -s "${FPK_CERT}" ] || [ ! -s "${FPK_KEY}" ]; then
    echo "FPK signing requires FN_KNOCK_FPK_CERT and FN_KNOCK_FPK_KEY (default: ~/Local/fnos-key/developer.{crt,key})" >&2
    return 1
  fi
  FPK_CERT="$(cd "$(dirname "${FPK_CERT}")" && pwd)/$(basename "${FPK_CERT}")"
  FPK_KEY="$(cd "$(dirname "${FPK_KEY}")" && pwd)/$(basename "${FPK_KEY}")"
  FNPACK_BIN="$(command -v "${FNPACK_BIN}")"
  FNPACK_BIN="$(cd "$(dirname "${FNPACK_BIN}")" && pwd)/$(basename "${FNPACK_BIN}")"
  openssl x509 -in "${FPK_CERT}" -noout -checkend 0
}

build_signed_fpk() {
  local stage="$1" app="$2" platform="$3" version="$4"
  (
    cd "${stage}"
    COPYFILE_DISABLE=1 "${FNPACK_BIN}" build --directory . --key "${FPK_KEY}" --cert "${FPK_CERT}"
    verify_signed_fpk --app "${app}" --platform "${platform}" --version "${version}" "${app}.fpk"
  )
}
