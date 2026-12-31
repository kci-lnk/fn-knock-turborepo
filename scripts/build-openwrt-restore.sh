#!/bin/bash
# Sourced by build-openwrt-ipk.sh. Keep the installer's trust roots scoped to
# the exact build it ships with. No private keys enter package staging trees.
restore_usign() {
  if command -v usign >/dev/null; then command -v usign; return; fi
  local dir="$1" commit=c4c72b1b07945ee192361dc751291a7c98d6adcd
  (
    set -e
    cd "$dir"
    curl --fail --location --silent --show-error --retry 2 \
      "https://codeload.github.com/openwrt/usign/tar.gz/${commit}" -o source.tar.gz || exit 1
    [ "$(compute_file_sha256 source.tar.gz)" = d647f4978f56a159fe29c6888fadb1c008d0be52168c3215338f14bc47a3ae25 ] || exit 1
    tar -xzf source.tar.gz --strip-components=1 || exit 1
    cc -O2 -o usign ed25519.c edsign.c f25519.c fprime.c sha512.c main.c base64.c || exit 1
    printf '%s/usign\n' "$dir"
  )
}

build_restore_packages() (
  set -eu
  local version="$1" name=luci-app-fn-knock-restore
  shift
  local dir="$WORK_DIR/restore" secrets tool bin arch format file size
  local data="$dir/data" control="$dir/CONTROL" manifest="$dir/data/usr/share/fn-knock-restore"
  local deps="luci-base, rpcd-mod-file, uclient-fetch, ca-bundle, usign"
  local release
  release="$(apk_package_version "$version")"
  mkdir -p "$manifest" "$control"
  secrets="$(mktemp -d "${TMPDIR:-/tmp}/fn-knock-sign.XXXXXX")"
  trap 'rm -rf "$secrets"' EXIT
  tool="$(restore_usign "$secrets")"
  rsync -a "$TEMPLATE_DIR/restore/" "$data/"
  "$tool" -G -s "$secrets/secret" -p "$manifest/manifest.pub"
  if format_enabled apk "$@"; then
    openssl genrsa -out "$secrets/fn-knock.pem" 3072 2>/dev/null
    openssl rsa -in "$secrets/fn-knock.pem" -pubout -out "$manifest/fn-knock.pem" 2>/dev/null
    docker run --rm -v "$secrets:/sign:ro" -v "$OUTPUT_DIR:/out" \
      -v "$manifest:/keys:ro" "$APK_DOCKER_IMAGE" sh -ec '
        for package in /out/fn-knock_*.apk; do
          apk adbsign --allow-untrusted --sign-key /sign/fn-knock.pem "$package"
          apk --keys-dir /keys verify "$package"
        done
      '
  fi
  : > "$manifest/manifest"
  for bin in "$OUTPUT_DIR"/fn-knock_*; do
    [ -f "$bin" ] || continue
    file="${bin##*/}"
    format="${file##*.}"
    arch="${file#fn-knock_}"
    arch="${arch#*_}"
    arch="${arch%.*}"
    size=$(du -sk "$WORK_DIR/$arch/data" | awk '{print $1}')
    printf '%s %s %s %s %d %d %s\n' "$arch" "$format" "$version" "$file" \
      "$(wc -c < "$bin")" "$size" "$(compute_file_sha256 "$bin")" >> "$manifest/manifest"
  done
  [ -s "$manifest/manifest" ] || fail 'No OpenWrt packages for restore'
  "$tool" -S -s "$secrets/secret" -m "$manifest/manifest" -x "$manifest/manifest.sig"
  "$tool" -V -q -p "$manifest/manifest.pub" -m "$manifest/manifest" -x "$manifest/manifest.sig"
  cat > "$control/control" <<EOF
Package: $name
Version: $version-$PACKAGE_RELEASE
Architecture: all
Maintainer: kci-lnk <https://github.com/kci-lnk>
Section: luci
Depends: $deps
Installed-Size: $(du -sk "$data" | awk '{print $1}')
Description: Install and restore fn-knock from a trusted backup
EOF
  cat > "$control/postinst" <<'EOF'
#!/bin/sh
[ -n "$IPKG_INSTROOT" ] && exit 0
rm -f /tmp/luci-indexcache /tmp/luci-modulecache/* 2>/dev/null || :
/etc/init.d/rpcd reload 2>/dev/null || :
EOF
  printf '#!/bin/sh\nexit 0\n' > "$control/prerm"
  cp "$control/postinst" "$control/postrm"
  chmod 755 "$control/postinst" "$control/prerm" "$control/postrm"
  if format_enabled ipk "$@"; then
    printf '2.0\n' > "$dir/debian-binary"
    create_tarball "$control" "$dir/control.tar.gz"
    create_tarball "$data" "$dir/data.tar.gz"
    create_ipk_archive "$dir" "$OUTPUT_DIR/${name}_${version}-${PACKAGE_RELEASE}_all.ipk" \
      "$dir/debian-binary" "$dir/control.tar.gz" "$dir/data.tar.gz"
  fi
  if format_enabled apk "$@"; then
    prepare_apk_lifecycle_scripts "$control" "$dir/apk-scripts"
    prepare_apk_metadata_files "$data" "$control" "$name"
    create_apk_archive "$data" "$dir/apk-scripts" "$OUTPUT_DIR/$name-$release.apk" noarch \
      "$version" "$name" "LuCI fn-knock restore assistant" "$HOMEPAGE" "fn-knock/restore" "$deps"
  fi
)
