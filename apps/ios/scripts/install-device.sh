#!/bin/bash
# Build the iOS app and install it on your iPhone (cable, or Wi-Fi once paired), then open it.
#   apps/ios/scripts/install-device.sh              the one paired iPhone
#   apps/ios/scripts/install-device.sh --no-launch  install without opening it
# Pick a phone when several are paired: OROCHI_IOS_DEVICE=<name or UDID>, in the environment or
# in Local.xcconfig. Nothing about the phone is stored in the repo. Works with a free Personal
# Team (installs last 7 days) or a paid team; needs apps/ios/Config/Local.xcconfig.
set -euo pipefail

launch=1
for arg in "$@"; do
  case "$arg" in
    --no-launch) launch=0 ;;
    -h|--help) sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown argument '$arg' (use --no-launch or --help)" >&2; exit 2 ;;
  esac
done

# shellcheck source=common.sh
source "$(dirname "$0")/common.sh"
out="$root/target/ios"
mkdir -p "$out"

want="${OROCHI_IOS_DEVICE:-$(cfg OROCHI_IOS_DEVICE)}"

# Paired physical iPhones, from devicectl's JSON (read with plutil; no other tools needed).
list="$out/devices.json"
xcrun devicectl list devices --quiet --json-output "$list" >/dev/null 2>&1 \
  || die "could not list devices (xcrun devicectl). Is Xcode set up?"
field() { plutil -extract "result.devices.$1.$2" raw -o - "$list" 2>/dev/null || true; }

names=() udids=()
i=0
while [ -n "$(field "$i" identifier)" ]; do
  if [ "$(field "$i" hardwareProperties.reality)" = physical ] \
    && [ "$(field "$i" hardwareProperties.platform)" = iOS ] \
    && [ "$(field "$i" connectionProperties.pairingState)" = paired ]; then
    name="$(field "$i" deviceProperties.name)"
    udid="$(field "$i" hardwareProperties.udid)"
    if [ -z "$want" ] || [ "$want" = "$name" ] || [ "$want" = "$udid" ] || [ "$want" = "$(field "$i" identifier)" ]; then
      names+=("$name")
      udids+=("$udid")
    fi
  fi
  i=$((i + 1))
done

if [ "${#udids[@]}" -eq 0 ]; then
  if [ -n "$want" ]; then die "no paired iPhone matches OROCHI_IOS_DEVICE='$want'."; fi
  die "no paired iPhone. Connect it with a cable once, trust this Mac and turn on Developer Mode
  (Settings -> Privacy & Security); see docs/ios.md."
fi
if [ "${#udids[@]}" -gt 1 ]; then
  die "several paired iPhones (${names[*]}); pick one with OROCHI_IOS_DEVICE=<name>."
fi
name="${names[0]}"
udid="${udids[0]}"

echo "==> Building for $name (bundle id $bundle_id)"
xcodebuild build \
  -project "$ios/Orochi.xcodeproj" \
  -scheme Orochi \
  -configuration Debug \
  -destination "id=$udid" \
  -derivedDataPath "$out/dd-device" \
  -allowProvisioningUpdates \
  -allowProvisioningDeviceRegistration \
  -quiet \
  || die "build failed. If $name is not found: unlock it and put it on the same Wi-Fi as this Mac,
  or connect the cable."

echo "==> Installing on $name"
xcrun devicectl device install app --quiet --device "$udid" "$out/dd-device/Build/Products/Debug-iphoneos/Orochi.app" \
  || die "install failed; unlock $name and try again."

if [ "$launch" = 1 ]; then
  xcrun devicectl device process launch --quiet --terminate-existing --device "$udid" "$bundle_id" >/dev/null 2>&1 \
    && echo "==> Opened Orochi on $name" \
    || echo "Installed. Open Orochi on $name (it could not be opened from here: the phone may be locked)."
else
  echo "Installed on $name."
fi
