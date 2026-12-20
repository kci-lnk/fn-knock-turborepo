#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
package="$root/apps/fn-knock-lite"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export TRIM_PKGVAR="$work"

node - "$package" <<'JS'
const assert = require("node:assert/strict");
const fs = require("node:fs");
for (const name of ["install", "config"]) {
  const steps = JSON.parse(fs.readFileSync(process.argv[2] + "/wizard/" + name));
  const field = steps.flatMap(step => step.items).find(item => item.field === "wizard_listen_ipv6");
  assert.equal(field.type, "checkbox");
  assert.deepEqual(field.initValue, []);
  assert.equal(field.options[0].value, "1");
}
JS

sed '/^# Serialize app-center invocations/,$d' "$package/cmd/main" > "$work/functions.sh"
source "$work/functions.sh"
unset wizard_listen_ipv6
load_runtime_ports
[[ "$(printenv FN_KNOCK_LISTEN_IPV6)" == 0 ]]
for wizard_listen_ipv6 in 1 '["1"]' '[1]'; do
    load_runtime_ports
    [[ "$(printenv FN_KNOCK_LISTEN_IPV6)" == 1 ]]
done
for wizard_listen_ipv6 in '' 0 '[]' invalid; do
    load_runtime_ports
    [[ "$(printenv FN_KNOCK_LISTEN_IPV6)" == 0 ]]
done
