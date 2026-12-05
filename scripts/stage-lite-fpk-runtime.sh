#!/bin/bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ARTIFACTS_DIR="${FN_KNOCK_ARTIFACTS_DIR:-${ROOT_DIR}/dist/fn-knock-artifacts}"
RUNTIME_DIR="${ARTIFACTS_DIR}/runtime"
LITE_RUNTIME_DIR="${ARTIFACTS_DIR}/runtime-lite"

cd "${ROOT_DIR}"
test -d "${RUNTIME_DIR}/server"
FN_KNOCK_FRONTEND_TARGET=fpk-lite VITE_FN_KNOCK_DEFAULT_AUTH_PORT=8997 \
  npx turbo run build --filter=server-admin-view --filter=server-auth-view

work="$(mktemp -d "${ARTIFACTS_DIR}/runtime-lite.XXXXXXXX")"
trap 'rm -rf "${work}"' EXIT
mkdir -p "${work}/server-auth-view/dist" "${work}/ui/www"
rsync -a "${RUNTIME_DIR}/server/" "${work}/server/"
rsync -a apps/server-admin-view/dist/ "${work}/ui/www/"
rsync -a apps/server-auth-view/dist/ "${work}/server-auth-view/dist/"
mkdir -p "${LITE_RUNTIME_DIR}"
rsync -a --delete "${work}/" "${LITE_RUNTIME_DIR}/"
