#!/bin/bash
# Build the disk image of the desktop app.
# Usage: macos.sh <rustle-desktop binary> <version> <output.dmg>
set -euo pipefail
binary=$1 version=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

app="$root/Rustle.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/rustle-desktop"
cp "$here/rustle.icns" "$here/../LICENSE" "$app/Contents/Resources"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>io.github.a-mayur.rustle</string>
  <key>CFBundleName</key><string>Rustle</string>
  <key>CFBundleExecutable</key><string>rustle-desktop</string>
  <key>CFBundleIconFile</key><string>rustle</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# An ad-hoc signature. Apple Silicon does not start a program without one.
codesign --force --sign - "$app"
ln -s /Applications "$root/Applications"
hdiutil create -volname Rustle -srcfolder "$root" -format UDZO "$out"
