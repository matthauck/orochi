# Shared by the iOS scripts (sourced, not run). Sets ios, root, local_cfg, team and bundle_id,
# checks Local.xcconfig and finds Xcode.

here="$(cd "$(dirname "${BASH_SOURCE[1]}")" && pwd)"
ios="$(cd "$here/.." && pwd)"
root="$(cd "$ios/../.." && pwd)"
local_cfg="$ios/Config/Local.xcconfig"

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
[ -n "$team" ] || die "DEVELOPMENT_TEAM is empty in $local_cfg (Xcode -> Settings -> Accounts, or Apple Developer -> Membership details)."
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

[ -f "$root/web/dist/index.html" ] || die "web/dist is missing; run 'make web' first (the app bundles the web client)."
