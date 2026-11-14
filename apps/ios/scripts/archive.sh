#!/bin/bash
# Archive the iOS app and export it for App Store Connect / TestFlight.
#   apps/ios/scripts/archive.sh            archive + export an .ipa under target/ios/
#   apps/ios/scripts/archive.sh --upload   archive + upload the build to App Store Connect
# Needs a paid Apple Developer account signed in to Xcode (Settings -> Accounts) and
# apps/ios/Config/Local.xcconfig with DEVELOPMENT_TEAM and PRODUCT_BUNDLE_IDENTIFIER.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
ios="$(cd "$here/.." && pwd)"
root="$(cd "$ios/../.." && pwd)"
out="$root/target/ios"
local_cfg="$ios/Config/Local.xcconfig"

destination=export
for arg in "$@"; do
  case "$arg" in
    --upload) destination=upload ;;
    -h|--help) sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown argument '$arg' (use --upload or --help)" >&2; exit 2 ;;
  esac
done

die() { echo "error: $*" >&2; exit 1; }

# Read `KEY = value` from Local.xcconfig (last assignment wins; trailing // comments stripped).
cfg() {
  sed -n -E "s|^[[:space:]]*$1[[:space:]]*=[[:space:]]*([^/]*[^/[:space:]])?[[:space:]]*(//.*)?$|\1|p" "$local_cfg" | tail -n 1
}

[ -f "$local_cfg" ] || die "$local_cfg is missing.
  cp apps/ios/Config/Local.xcconfig.example apps/ios/Config/Local.xcconfig
  then set DEVELOPMENT_TEAM (your Apple team id) and PRODUCT_BUNDLE_IDENTIFIER (a reverse-DNS id you own)."
team="$(cfg DEVELOPMENT_TEAM)"
bundle_id="$(cfg PRODUCT_BUNDLE_IDENTIFIER)"
[ -n "$team" ] || die "DEVELOPMENT_TEAM is empty in $local_cfg (Apple Developer -> Membership details)."
[ "$team" != "ABCDE12345" ] || die "DEVELOPMENT_TEAM in $local_cfg is still the example value."
[ -n "$bundle_id" ] || die "PRODUCT_BUNDLE_IDENTIFIER is empty in $local_cfg."
case "$bundle_id" in
  com.example.*|dev.orochi.*) die "PRODUCT_BUNDLE_IDENTIFIER '$bundle_id' is a placeholder; use an id you own." ;;
esac

# xcodebuild needs full Xcode, not the Command Line Tools.
if [ -z "${DEVELOPER_DIR:-}" ]; then
  case "$(xcode-select -p 2>/dev/null)" in
    */CommandLineTools*) export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer ;;
  esac
fi
[ -x "${DEVELOPER_DIR:-$(xcode-select -p)}/usr/bin/xcodebuild" ] || die "Xcode not found; install it or set DEVELOPER_DIR."

[ -f "$root/web/dist/index.html" ] || die "web/dist is missing; run 'make web' first (the app bundles it for demo mode)."

# Monotonic on the linear main branch, so each upload has a higher build number.
build="$(git -C "$root" rev-list --count HEAD)"
version="$(sed -n -E 's/^MARKETING_VERSION[[:space:]]*=[[:space:]]*([0-9.]+).*/\1/p' "$ios/Config/Base.xcconfig")"
echo "==> Orochi $version ($build), team $team, bundle id $bundle_id, destination: $destination"

mkdir -p "$out"
archive="$out/Orochi.xcarchive"
export_dir="$out/export-$build"

cat > "$out/ExportOptions.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>method</key>
	<string>app-store-connect</string>
	<key>destination</key>
	<string>$destination</string>
	<key>teamID</key>
	<string>$team</string>
	<key>signingStyle</key>
	<string>automatic</string>
	<key>uploadSymbols</key>
	<true/>
</dict>
</plist>
PLIST

echo "==> Archiving"
xcodebuild archive \
  -project "$ios/Orochi.xcodeproj" \
  -scheme Orochi \
  -configuration Release \
  -destination 'generic/platform=iOS' \
  -archivePath "$archive" \
  -allowProvisioningUpdates \
  CURRENT_PROJECT_VERSION="$build"

echo "==> Exporting ($destination)"
xcodebuild -exportArchive \
  -archivePath "$archive" \
  -exportOptionsPlist "$out/ExportOptions.plist" \
  -exportPath "$export_dir" \
  -allowProvisioningUpdates

if [ "$destination" = upload ]; then
  echo "Uploaded build $version ($build). It shows up in App Store Connect -> TestFlight after processing (a few minutes)."
else
  echo "Exported to $export_dir. Upload it with: make ios-upload (or Transporter)."
fi
