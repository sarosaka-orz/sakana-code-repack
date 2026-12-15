#!/usr/bin/env bash
# Build Linux release packages for Sakana Code Linux.
#
# Outputs into dist/:
#   - sakana-code_<version>_amd64.deb
#   - sakana-code-<version>-1.x86_64.rpm
#   - sakana-code-<version>-linux-x86_64.tar.gz   (Arch / generic Linux layout)
#
# Requires: cargo, and dpkg-deb for the .deb and rpmbuild for the .rpm.
# Missing packaging tools are reported and the corresponding format is skipped.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(python3 -c 'import json; print(json.load(open("src-tauri/tauri.conf.json"))["version"])')"
PACKAGE="sakana-code"
ARCH="x86_64"
DEB_ARCH="amd64"
MAINTAINER="Sakana Code Linux Repack <noreply@example.invalid>"
BINARY="${BINARY:-$ROOT/src-tauri/target/release/sakanacode}"
DIST="$ROOT/dist"

if [ ! -x "$BINARY" ]; then
  echo "==> Building release binary ($BINARY)"
  cargo build --release --manifest-path src-tauri/Cargo.toml
fi
test -x "$BINARY"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$DIST"

# Install tree shared by the tarball and package builds.
STAGE="$WORK/stage"
mkdir -p "$STAGE/usr/bin" \
         "$STAGE/usr/share/applications" \
         "$STAGE/usr/share/doc/$PACKAGE" \
         "$STAGE/usr/share/licenses/$PACKAGE"
for size in 32 128 256 512; do
  mkdir -p "$STAGE/usr/share/icons/hicolor/${size}x${size}/apps"
done

install -Dm755 "$BINARY" "$STAGE/usr/bin/sakanacode"
install -Dm644 packaging/sakanacode.desktop "$STAGE/usr/share/applications/sakanacode.desktop"
install -Dm644 src-tauri/icons/32x32.png "$STAGE/usr/share/icons/hicolor/32x32/apps/sakanacode.png"
install -Dm644 src-tauri/icons/128x128.png "$STAGE/usr/share/icons/hicolor/128x128/apps/sakanacode.png"
install -Dm644 src-tauri/icons/256x256.png "$STAGE/usr/share/icons/hicolor/256x256/apps/sakanacode.png"
install -Dm644 src-tauri/icons/512x512.png "$STAGE/usr/share/icons/hicolor/512x512/apps/sakanacode.png"
install -Dm644 LICENSE "$STAGE/usr/share/licenses/$PACKAGE/LICENSE"
install -Dm644 THIRD_PARTY_NOTICES.md "$STAGE/usr/share/doc/$PACKAGE/THIRD_PARTY_NOTICES.md"
install -Dm644 README.md "$STAGE/usr/share/doc/$PACKAGE/README.md"
install -Dm644 README.zh-TW.md "$STAGE/usr/share/doc/$PACKAGE/README.zh-TW.md"
install -Dm644 README.ja.md "$STAGE/usr/share/doc/$PACKAGE/README.ja.md"

# ── Arch Linux / generic tarball ─────────────────────────────────────────
TARBALL_ROOT="$WORK/${PACKAGE}-${VERSION}-linux-${ARCH}"
mkdir -p "$TARBALL_ROOT"
cp -a "$STAGE/." "$TARBALL_ROOT/"
cp README.md README.zh-TW.md README.ja.md LICENSE THIRD_PARTY_NOTICES.md "$TARBALL_ROOT/"
TARBALL="$DIST/${PACKAGE}-${VERSION}-linux-${ARCH}.tar.gz"
tar -C "$WORK" -czf "$TARBALL" "${PACKAGE}-${VERSION}-linux-${ARCH}"
echo "==> built $TARBALL"

# ── Debian package ───────────────────────────────────────────────────────
if command -v dpkg-deb >/dev/null 2>&1; then
  DEB_ROOT="$WORK/deb"
  mkdir -p "$DEB_ROOT/DEBIAN"
  cp -a "$STAGE/." "$DEB_ROOT/"
  install -Dm644 LICENSE "$DEB_ROOT/usr/share/doc/$PACKAGE/copyright"
  cat > "$DEB_ROOT/DEBIAN/control" <<EOF
Package: $PACKAGE
Version: $VERSION
Section: devel
Priority: optional
Architecture: $DEB_ARCH
Maintainer: $MAINTAINER
Homepage: https://github.com/sarosaka-orz/sakana-code-repack
Installed-Size: $(du -sk "$DEB_ROOT" | cut -f1)
Depends: libwebkit2gtk-4.1-0, libgtk-3-0, libsoup-3.0-0, libssl3, bubblewrap
Description: Unofficial Linux desktop client for Sakana Code
 Tauri-based desktop client with an in-process Rust coding agent core,
 session transcripts, tool modules, UI plugins, and Linux kernel sandboxing.
EOF
  DEB="$DIST/${PACKAGE}_${VERSION}_${DEB_ARCH}.deb"
  dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB" >/dev/null
  echo "==> built $DEB"
else
  echo "!! dpkg-deb not found; skipping .deb"
fi

# ── RPM package ──────────────────────────────────────────────────────────
if command -v rpmbuild >/dev/null 2>&1; then
  RPM_TOP="$WORK/rpm"
  mkdir -p "$RPM_TOP"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
  cat > "$RPM_TOP/SPECS/$PACKAGE.spec" <<EOF
%global debug_package %{nil}
%global _build_id_links none
Name: $PACKAGE
Version: $VERSION
Release: 1
Summary: Unofficial Linux desktop client for Sakana Code
License: Apache-2.0
URL: https://github.com/sarosaka-orz/sakana-code-repack
BuildArch: $ARCH
AutoReqProv: no
Requires: webkit2gtk4.1, gtk3, libsoup3, openssl-libs, bubblewrap

%description
Tauri-based desktop client with an in-process Rust coding agent core,
session transcripts, tool modules, UI plugins, and Linux kernel sandboxing.

%install
mkdir -p %{buildroot}/usr
cp -a $STAGE/. %{buildroot}/

%files
/usr/bin/sakanacode
/usr/share/applications/sakanacode.desktop
/usr/share/icons/hicolor/32x32/apps/sakanacode.png
/usr/share/icons/hicolor/128x128/apps/sakanacode.png
/usr/share/icons/hicolor/256x256/apps/sakanacode.png
/usr/share/icons/hicolor/512x512/apps/sakanacode.png
/usr/share/licenses/$PACKAGE/LICENSE
/usr/share/doc/$PACKAGE/README.md
/usr/share/doc/$PACKAGE/README.zh-TW.md
/usr/share/doc/$PACKAGE/README.ja.md
/usr/share/doc/$PACKAGE/THIRD_PARTY_NOTICES.md
EOF
  rpmbuild --define "_topdir $RPM_TOP" -bb "$RPM_TOP/SPECS/$PACKAGE.spec" >/dev/null
  cp "$RPM_TOP/RPMS/$ARCH"/*.rpm "$DIST/"
  echo "==> built $(ls "$RPM_TOP/RPMS/$ARCH"/*.rpm | head -1)"
else
  echo "!! rpmbuild not found; skipping .rpm"
fi

echo "==> artifacts:"
ls -lh "$DIST"
