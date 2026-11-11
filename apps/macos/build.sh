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
# apps/macos/icon.png is a full-bleed 1024x1024 square with no margin, corner rounding or shadow:
# macOS 26 masks it itself, and puts any icon with a baked-in margin on a white plate.
icon="$here/icon.png"
if [ -f "$icon" ]; then
  set_dir="$(mktemp -d)/Orochi.iconset"
  mkdir -p "$set_dir"
  for s in 16 32 128 256 512; do
    sips -z $s $s "$icon" --out "$set_dir/icon_${s}x${s}.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) "$icon" --out "$set_dir/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "$set_dir" -o "$app/Contents/Resources/Orochi.icns" || true
fi
codesign --force -s - "$app"
echo "built $app"
