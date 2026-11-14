#!/bin/bash
# Archive the iOS app and export it for App Store Connect / TestFlight.
#   apps/ios/scripts/archive.sh            archive + export an .ipa under target/ios/
#   apps/ios/scripts/archive.sh --upload   archive + upload the build to App Store Connect
# Needs a paid Apple Developer account signed in to Xcode (Settings -> Accounts) and
# apps/ios/Config/Local.xcconfig with DEVELOPMENT_TEAM and PRODUCT_BUNDLE_IDENTIFIER.
set -euo pipefail

destination=export
for arg in "$@"; do
  case "$arg" in
    --upload) destination=upload ;;
    -h|--help) sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown argument '$arg' (use --upload or --help)" >&2; exit 2 ;;
  esac
done

# shellcheck source=common.sh
source "$(dirname "$0")/common.sh"
out="$root/target/ios"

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
