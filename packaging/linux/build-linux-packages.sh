#!/usr/bin/env bash
# Builds Pure Rust Record Labs Linux packages from `cargo build --release -p desktop`:
#   - record-labs_<v>_<deb_arch>.deb          (Debian, Ubuntu, Pop!_OS, Mint)
#   - record-labs-<v>-1.<arch>.rpm            (Fedora, RHEL, Rocky, Alma, openSUSE)
#   - record-labs-<v>-linux-<arch>.tar.xz     + PKGBUILD (Arch Linux / AUR)
#   - RecordLabs-<v>-<arch>.AppImage          (Universal portable AppImage)
#
# Usage:
#   PREBUILT_BIN=/path/to/record-labs packaging/linux/build-linux-packages.sh [version]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VERSION="${1:-0.2.5}"
ARCH="$(uname -m)"
DEB_ARCH="amd64"
RPM_ARCH="$ARCH"
if [[ "$ARCH" == "aarch64" || "$ARCH" == "arm64" ]]; then
  DEB_ARCH="arm64"
  RPM_ARCH="aarch64"
elif [[ "$ARCH" == "x86_64" ]]; then
  DEB_ARCH="amd64"
  RPM_ARCH="x86_64"
fi

BIN_PATH="${PREBUILT_BIN:-$RUST_ROOT/target/release/record-labs}"
if [[ -z "${PREBUILT_BIN:-}" ]]; then
  cd "$RUST_ROOT"
  cargo build --release -p desktop --bin record-labs
fi

if [[ ! -x "$BIN_PATH" ]]; then
  echo "error: record-labs binary not found at $BIN_PATH" >&2
  exit 1
fi

OUT="${OUT_DIR:-$RUST_ROOT/dist/linux}"
WORK="${WORK_DIR:-/tmp/rl-linux-pkg-work}"
NAME="record-labs"
rm -rf "$OUT" "$WORK"
mkdir -p "$OUT" "$WORK"

stage_tree() {
  local dest="$1"
  local pkg_type="$2"
  mkdir -p \
    "$dest/usr/bin" \
    "$dest/usr/share/applications" \
    "$dest/usr/share/metainfo" \
    "$dest/usr/share/record-labs" \
    "$dest/usr/lib/firewalld/services"
  install -m 755 "$BIN_PATH" "$dest/usr/bin/$NAME"
  install -m 644 "$SCRIPT_DIR/record-labs.desktop" "$dest/usr/share/applications/$NAME.desktop"
  for size in 64x64 128x128 256x256 512x512; do
    mkdir -p "$dest/usr/share/icons/hicolor/$size/apps"
    install -m 644 "$RUST_ROOT/assets/icons/hicolor/$size/record-labs.png" \
      "$dest/usr/share/icons/hicolor/$size/apps/$NAME.png"
  done
  sed "s/@VERSION@/$VERSION/; s/@DATE@/$(date -u +%Y-%m-%d)/" \
    "$SCRIPT_DIR/record-labs.metainfo.xml" > "$dest/usr/share/metainfo/$NAME.metainfo.xml"
  install -m 644 "$SCRIPT_DIR/record-labs-connect.xml" \
    "$dest/usr/lib/firewalld/services/record-labs-connect.xml"
  if [[ "$pkg_type" == "deb" ]]; then
    install -d -m 755 "$dest/etc/ufw/applications.d"
    install -m 644 "$SCRIPT_DIR/record-labs.ufw" "$dest/etc/ufw/applications.d/$NAME"
  fi
  echo "$pkg_type" > "$dest/usr/share/record-labs/package-type"
}

installed_kb() {
  du -sk "$1" | cut -f1
}

build_deb() {
  local root="$WORK/deb"
  stage_tree "$root" deb
  mkdir -p "$root/DEBIAN"
  echo "/etc/ufw/applications.d/$NAME" > "$root/DEBIAN/conffiles"
  cat > "$root/DEBIAN/control" <<EOF
Package: $NAME
Version: $VERSION
Section: sound
Priority: optional
Architecture: $DEB_ARCH
Maintainer: Record Labs <hasbenyek@users.noreply.github.com>
Installed-Size: $(installed_kb "$root")
Depends: libc6 (>= 2.35), libasound2t64 | libasound2, libxkbcommon0, libwayland-client0 | libx11-6, libvulkan1 | libgl1, xdg-utils
Recommends: pipewire-alsa | pulseaudio-utils, ffmpeg, zenity | kdialog
Homepage: https://github.com/hasbenyek/record-labs-windows
Description: Record Labs Pure Rust music player
 Fast lightweight desktop music player built with Rust, Iced 0.14, wgpu,
 Symphonia, and native MPRIS2 media controls.
EOF
  cat > "$root/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
exit 0
EOF
  cp "$root/DEBIAN/postinst" "$root/DEBIAN/postrm"
  chmod 755 "$root/DEBIAN/postinst" "$root/DEBIAN/postrm"

  local deb_out="$OUT/${NAME}_${VERSION}_${DEB_ARCH}.deb"
  if command -v dpkg-deb >/dev/null 2>&1; then
    dpkg-deb --root-owner-group -Zxz -z6 --build "$root" "$deb_out"
  else
    local deb_work="$WORK/deb-archive"
    rm -rf "$deb_work"
    mkdir -p "$deb_work"
    printf "2.0\n" > "$deb_work/debian-binary"
    tar -C "$root/DEBIAN" --owner=0 --group=0 --numeric-owner -cf - . | xz -T2 -6 > "$deb_work/control.tar.xz"
    tar -C "$root" --exclude='./DEBIAN' --exclude='DEBIAN' --owner=0 --group=0 --numeric-owner -cf - . | xz -T2 -6 > "$deb_work/data.tar.xz"
    (cd "$deb_work" && ar -rcSD "$deb_out" debian-binary control.tar.xz data.tar.xz)
  fi
}

build_rpm() {
  if ! command -v rpmbuild >/dev/null 2>&1; then
    echo "warning: rpmbuild not found, skipping .rpm"
    return 0
  fi
  local top="$WORK/rpm"
  local tree="$WORK/rpm-tree"
  mkdir -p "$top"/{BUILD,RPMS,SOURCES,SPECS,SRPMS,BUILDROOT}
  stage_tree "$tree" rpm
  cat > "$top/SPECS/$NAME.spec" <<EOF
Name:           $NAME
Version:        $VERSION
Release:        1
Summary:        Record Labs Pure Rust music player
License:        Proprietary
URL:            https://github.com/hasbenyek/record-labs-windows
AutoReqProv:    no
Requires:       libasound.so.2()(64bit), xdg-utils
%global __os_install_post %{nil}
%global debug_package %{nil}
%global _build_id_links none
%define _binary_payload w6.xzdio

%description
Record Labs Pure Rust music player with synced lyrics, music videos,
Listen Together, Record Labs Connect, and native MPRIS2 integration.

%install
cp -a "$tree/." %{buildroot}/

%post
update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || :
gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || :

%postun
update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || :

%files
/usr/bin/$NAME
/usr/share/applications/$NAME.desktop
/usr/share/icons/hicolor/*/apps/$NAME.png
/usr/share/metainfo/$NAME.metainfo.xml
/usr/lib/firewalld/services/record-labs-connect.xml
/usr/share/record-labs/package-type
EOF
  mkdir -p "$top/rpmdb"
  rpm --initdb --dbpath "$top/rpmdb" >/dev/null 2>&1 || true
  rpmbuild --quiet --nodeps --target "$RPM_ARCH" --define "_topdir $top" --define "_dbpath $top/rpmdb" -bb "$top/SPECS/$NAME.spec"
  find "$top/RPMS" -name '*.rpm' -exec cp {} "$OUT/" \;
}

build_arch_tarball() {
  local tree="$WORK/arch-tree"
  stage_tree "$tree" aur
  local tarball="$NAME-$VERSION-linux-$ARCH.tar.xz"
  tar -C "$tree" --owner=0 --group=0 -cf - . | xz -T2 -6 > "$OUT/$tarball"
  local sum
  sum="$(sha256sum "$OUT/$tarball" | cut -d' ' -f1)"
  sed "s/@VERSION@/$VERSION/; s/@SHA256@/$sum/" "$SCRIPT_DIR/PKGBUILD.bin.in" > "$OUT/PKGBUILD"
}

build_appimage() {
  local appdir="$WORK/RecordLabs.AppDir"
  stage_tree "$appdir" appimage
  cat > "$appdir/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/record-labs" "$@"
EOF
  chmod 755 "$appdir/AppRun"
  cp "$appdir/usr/share/applications/$NAME.desktop" "$appdir/$NAME.desktop"
  cp "$appdir/usr/share/icons/hicolor/256x256/apps/$NAME.png" "$appdir/$NAME.png"
  ln -sf "$NAME.png" "$appdir/.DirIcon"

  local tool="${APPIMAGETOOL:-}"
  if [[ -z "$tool" ]]; then
    if command -v appimagetool >/dev/null 2>&1; then
      tool="$(command -v appimagetool)"
    elif [[ -x "$HOME/.local/bin/appimagetool" ]]; then
      tool="$HOME/.local/bin/appimagetool"
    fi
  fi
  if [[ -z "$tool" ]]; then
    echo "warning: appimagetool not found, skipping .AppImage"
    return 0
  fi

  APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" "$tool" --no-appstream --comp zstd \
    "$appdir" "$OUT/RecordLabs-$VERSION-$ARCH.AppImage"
}

build_deb
build_rpm
build_arch_tarball
build_appimage

(cd "$OUT" && sha256sum ./* > SHA256SUMS-linux)
ls -la "$OUT"
