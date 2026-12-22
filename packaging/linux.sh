#!/bin/bash
# Build the Debian package of the desktop app.
# Usage: linux.sh <rustle-desktop binary> <version> <amd64|arm64> <output.deb>
set -euo pipefail
binary=$1 version=$2 arch=$3 out=$4
here=$(cd "$(dirname "$0")" && pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

install -Dm755 "$binary" "$root/usr/bin/rustle-desktop"
install -Dm644 "$here/rustle-desktop.desktop" "$root/usr/share/applications/rustle-desktop.desktop"
install -Dm644 "$here/rustle.png" "$root/usr/share/icons/hicolor/256x256/apps/rustle.png"
install -Dm644 "$here/rustle.svg" "$root/usr/share/icons/hicolor/scalable/apps/rustle.svg"
install -Dm644 "$here/../LICENSE" "$root/usr/share/doc/rustle-desktop/copyright"
mkdir "$root/DEBIAN"
# libc6 2.35 comes from the Ubuntu 22.04 build machine. The app loads the X11, Wayland and
# xkbcommon libraries at run time, so no tool finds them.
cat > "$root/DEBIAN/control" <<CONTROL
Package: rustle-desktop
Version: $version
Architecture: $arch
Maintainer: Rustle contributors
Homepage: https://github.com/a-mayur/rustle
Section: net
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: ca-certificates, libc6 (>= 2.35), libgcc-s1, libfontconfig1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0
Recommends: xdg-desktop-portal, xdg-utils
Description: Download manager with parallel connections
 Rustle splits a file into parts and downloads them in parallel. It resumes
 after a crash or restart and can limit the speed.
CONTROL
dpkg-deb --root-owner-group --build "$root" "$out"
