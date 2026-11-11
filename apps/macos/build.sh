#!/bin/bash
# Build Orochi.app into the given output dir (default: ../../target). Needs only the Xcode CLT.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$here/../../target}"
mkdir -p "$out"
app="$(cd "$out" && pwd)/Orochi.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$here/Info.plist" "$app/Contents/Info.plist"
swiftc -O -g -o "$app/Contents/MacOS/Orochi" "$here"/*.swift
# Debug symbols next to the app, so `sample`/crash reports of Orochi itself symbolicate.
rm -rf "$out/Orochi.app.dSYM"
dsymutil "$app/Contents/MacOS/Orochi" -o "$out/Orochi.app.dSYM"
icon="$here/../../web/public/icon-512.png"
if [ -f "$icon" ]; then
  set_dir="$(mktemp -d)/Orochi.iconset"
  mkdir -p "$set_dir"
  for s in 16 32 128 256 512; do
    sips -z $s $s "$icon" --out "$set_dir/icon_${s}x${s}.png" >/dev/null
  done
  cp "$set_dir/icon_32x32.png" "$set_dir/icon_16x16@2x.png"
  cp "$set_dir/icon_256x256.png" "$set_dir/icon_128x128@2x.png"
  cp "$set_dir/icon_512x512.png" "$set_dir/icon_256x256@2x.png"
  cp "$icon" "$set_dir/icon_512x512@2x.png"
  iconutil -c icns "$set_dir" -o "$app/Contents/Resources/Orochi.icns" || true
fi
codesign --force -s - "$app"
echo "built $app"
