#!/bin/bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
scratch="$(mktemp -d "${TMPDIR:-/tmp}/knock-restore-test.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
export FN_KNOCK_OPENWRT_OUTPUT_DIR="$scratch/out"
source "$root/scripts/build-openwrt-ipk.sh"
configure_tar_compatibility
version=2.6.6
make_test_package() {
  local arch="$1" fixture
  fixture="$WORK_DIR/${arch}"
  mkdir -p "$fixture/data/usr/share/fn-knock" "$fixture/scripts" "$fixture/control" "$fixture/data/etc/init.d"
  touch "$fixture/data/usr/share/fn-knock/restore-v1"
  printf '#!/bin/sh\necho "$1" >> /tmp/actions\n' > "$fixture/data/etc/init.d/fn-knock"
  chmod +x "$fixture/data/etc/init.d/fn-knock"
  cat > "$fixture/control/control" <<EOF
Package: fn-knock
Version: $version-1
Architecture: $arch
Description: smoke-test fixture
EOF
  printf 'test\n' > "$fixture/data/fixture"
  for phase in post-install post-upgrade pre-deinstall post-deinstall; do
    printf '#!/bin/sh\nexit 0\n' > "$fixture/scripts/$phase"
  done
  create_apk_archive "$fixture/data" "$fixture/scripts" "$OUTPUT_DIR/fn-knock_${version}-r1_${arch}.apk" "$arch" "$version" fn-knock fixture https://example.org fixture libc
  printf '2.0\n' > "$fixture/debian-binary"
  create_tarball "$fixture/control" "$fixture/control.tar.gz"
  create_tarball "$fixture/data" "$fixture/data.tar.gz"
  create_ipk_archive "$fixture" "$OUTPUT_DIR/fn-knock_${version}-1_${arch}.ipk" \
   "$fixture/debian-binary" "$fixture/control.tar.gz" "$fixture/data.tar.gz"
}
while IFS=: read -r arch gateway; do
  make_test_package "$arch"
done < <(read_arch_matrix "$DEFAULT_ARCH_MATRIX")
build_restore_packages "$version" ipk apk
d="$WORK_DIR/restore/data"
assets="$d/usr/share/fn-knock-restore"
test -x "$d/usr/libexec/fn-knock-restore"
sh -n "$d/usr/libexec/fn-knock-restore"
node --check "$d/www/luci-static/resources/view/fn-knock-restore.js"
while IFS= read -r file; do test -e "$d$file"; done < "$d/lib/upgrade/keep.d/fn-knock-restore"
tar -tzf "$OUTPUT_DIR/luci-app-fn-knock-restore_${version}-1_all.ipk" | grep 'data.tar.gz'
[ "$(wc -l < "$assets/manifest")" -eq 10 ]
while read -r arch format v file bytes size digest; do
  test "$version" = "$v"
  test -f "$WORK_DIR/$arch/data/fixture"
  test "$file" = "fn-knock_${version}-1_${arch}.ipk" || test "$file" = "fn-knock_${version}-r1_${arch}.apk"
  test "$digest" = "$(compute_file_sha256 "$OUTPUT_DIR/$file")"
  test "$bytes" -eq "$(wc -c < "$OUTPUT_DIR/$file")"
done < "$assets/manifest"
docker run --rm -v "$OUTPUT_DIR:/packages:ro" "$APK_DOCKER_IMAGE" sh -ec '
  mkdir /inspect /keys
  apk extract --allow-untrusted --destination /inspect /packages/luci-app-fn-knock-restore-*.apk
  cp /inspect/usr/share/fn-knock-restore/fn-knock.pem /keys/
  apk --keys-dir /keys verify /packages/fn-knock_*.apk
  test -x /inspect/usr/libexec/fn-knock-restore
  test -f /inspect/lib/upgrade/keep.d/fn-knock-restore
'
echo 'Restore packages and signed inventory OK'

# The fixture replaces only the downloaded application and network access.
# Use the target's own BusyBox, usign, package manager and sysupgrade.
for tag in 24.10.5 25.12.0; do
  docker run --rm --network none --platform linux/amd64 --entrypoint /bin/sh \
    -v "$OUTPUT_DIR:/packages:ro" "openwrt/rootfs:x86-64-$tag" -ec '
    mkdir -p /var/lock /usr/bin
    if command -v apk; then
      rm -f /etc/apk/repositories.d/*.list
      apk add --allow-untrusted /packages/luci-app-fn-knock-restore-*.apk
    else
      opkg install /packages/luci-app-fn-knock-restore_*.ipk
    fi
    sysupgrade -l >/tmp/kept
    for path in /usr/libexec/fn-knock-restore /usr/share/fn-knock-restore/manifest /etc/init.d/fn-knock-restore /lib/upgrade/keep.d/fn-knock-restore; do
      grep -Fx "$path" /tmp/kept
    done
    while read -r path; do
      [ -d "$path" ] || grep -Fx "$path" /tmp/kept
    done </lib/upgrade/keep.d/fn-knock-restore
    sysupgrade -b /tmp/keep.tar.gz
    tar -tzf /tmp/keep.tar.gz >/tmp/keep-entries
    grep -F "usr/share/fn-knock-restore/manifest.sig" /tmp/keep-entries
    if grep -F "backup.knock" /tmp/keep-entries; then exit 1; fi
    # Simulate a firmware change with only the keep archive and no package record.
    if command -v apk; then
      apk del luci-app-fn-knock-restore
    else
      opkg remove luci-app-fn-knock-restore
    fi
    test ! -e /usr/libexec/fn-knock-restore
    tar -xzf /tmp/keep.tar.gz -C / $(grep fn-knock-restore /tmp/keep-entries)
    test -x /usr/libexec/fn-knock-restore
    sysupgrade -l | grep -Fx /usr/libexec/fn-knock-restore
    printf "#!/bin/sh\ncp /packages/\${4##*/} \"\$3\"\n" >/usr/bin/uclient-fetch
    chmod +x /usr/bin/uclient-fetch
    if command -v opkg; then
      printf "#!/bin/sh\n[ \"\$1\" = update ] && exit 0\nexec /bin/opkg \"\$@\"\n" >/usr/bin/opkg
      chmod +x /usr/bin/opkg
    fi
    ctl=/usr/libexec/fn-knock-restore
    job=/etc/fn-knock/restore
    # Replace procd dispatch only, as containers have no running init.
    printf "#!/bin/sh\nexec /usr/libexec/fn-knock-restore worker\n" >/etc/init.d/fn-knock-restore
    upload=/tmp/fn-knock-restore/upload.knock
    submit() {
      hash=$(sha256sum "$upload")
      "$ctl" start "${hash%% *}"
    }
    "$ctl" prepare
    printf fixture > "$upload"
    "$ctl" prepare
    test ! -e "$upload"
    # The confirmation from one tab must not consume a different backup.
    printf first > "$upload"
    first=$(sha256sum "$upload")
    printf second > "$upload"
    if "$ctl" start "${first%% *}"; then exit 1; fi
    test ! -e "$job/backup.knock"
    test ! -e /etc/init.d/fn-knock
    test ! -e "$job/backend"
    "$ctl" cancel "$(cat "$job/id")"
    test ! -e "$job/backend"
    test ! -e /usr/bin/df
    printf "#!/bin/sh\necho 0\n" > /usr/bin/df
    chmod +x /usr/bin/df
    printf fixture > "$upload"
    if submit; then exit 1; fi
    "$ctl" status | grep "^error .*checking"
    test ! -e "$job/backup.knock"
    rm /usr/bin/df
    manifest=/usr/share/fn-knock-restore/manifest
    cp "$manifest" /tmp/clean
    echo invalid >> "$manifest"
    printf fixture > "$upload"
    if submit; then exit 1; fi
    "$ctl" status | grep "^error .*checking"
    test ! -e "$job/backup.knock"
    test ! -e /etc/init.d/fn-knock
    mv /tmp/clean "$manifest"
    cp /usr/bin/uclient-fetch /tmp/fetch
    echo "echo corrupt >> \"\$3\"" >> /usr/bin/uclient-fetch
    printf fixture > "$upload"
    if submit; then exit 1; fi
    "$ctl" status | grep "^error .*downloading"
    test ! -e /etc/init.d/fn-knock
    mv /tmp/fetch /usr/bin/uclient-fetch
    printf fixture > "$upload"
    submit
    if "$ctl" prepare; then exit 1; fi
    if "$ctl" cancel stale; then exit 1; fi
    (exec 9>>"$job/lock"; flock -n 9; if "$ctl" cancel "$(cat "$job/id")"; then exit 1; fi)
    test "$(cat "$job/backend")" = pending
    test "$(cat "$job/backup.knock")" = fixture
    grep -Fx restart /tmp/actions
    test ! -e "$job/hold-start"
    # Compatible main package: restoring again must work without the downloader.
    printf "ready" > "$job/backend"
    rm /usr/bin/uclient-fetch
    "$ctl" prepare
    printf updated > "$upload"
    submit
    test "$(cat "$job/backup.knock")" = updated
    test "$(grep -c "^restart$" /tmp/actions)" = 2
    test -e "$job/existing"
    # A failed fresh install is not an existing installation on retry.
    printf failed > "$job/backend"
    "$ctl" prepare
    test "$(cat "$job/backend")" = failed
    printf stale > "$upload"
    if "$ctl" start "${first%% *}"; then exit 1; fi
    test "$(cat "$job/backend")" = blocked
    printf retried > "$upload"
    submit
    test ! -e "$job/existing"
    test "$(cat "$job/backup.knock")" = retried
    echo "OpenWrt offline installation and handoff OK"
  '
done
