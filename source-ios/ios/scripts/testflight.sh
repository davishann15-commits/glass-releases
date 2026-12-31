#!/bin/bash
# Archives Glass for iPhone, signs it with your Apple Developer Program team and sends
# it to App Store Connect, where it shows up under TestFlight a few minutes later:
#   GLASS_TEAM=<team id> ios/scripts/testflight.sh             archive, sign, upload
#   GLASS_TEAM=<team id> ios/scripts/testflight.sh --keep      archive and sign only:
#                                                              the .ipa stays in ios/build/testflight
#   … --internal    a build only TestFlight's internal testers can get (it can't be sent
#                   on to external testers or the App Store)
#   … --symbols     also send the debug symbols (they carry this Mac's folder names;
#                   without them, crashes are still named from the archive kept here)
#   … --reuse       sign and send the archive the last run made, without building again
# What it needs first (docs/BUILD.md ▸ TestFlight): a paid team, since a free Personal
# Team can't upload; that team signed in under Xcode ▸ Settings ▸ Accounts, or an App
# Store Connect API key in ASC_KEY_ID, ASC_ISSUER_ID and ASC_KEY_PATH; and, to upload,
# the app created in App Store Connect with this bundle ID (GLASS_BUNDLE, app.glass.ios
# unless you say otherwise).
#
# Apple takes only numbers for a version: 1.0.0-beta.25 goes up as 1.0.0, with the
# project's build number (GLASS_BUILD to say another). Xcode raises that number by
# itself when App Store Connect already has it. The app goes on calling itself
# 1.0.0-beta.25 in Settings: that comes from the core.
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"   # ios/
cd "$HERE"

UPLOAD=upload INTERNAL=false SYMBOLS=false REUSE=false
for a in "$@"; do
  case "$a" in
    --keep) UPLOAD=export ;;
    --internal) INTERNAL=true ;;
    --symbols) SYMBOLS=true ;;
    --reuse) REUSE=true ;;
    *) echo "Unknown option $a (see the top of $0)" >&2; exit 2 ;;
  esac
done

TEAM="${GLASS_TEAM:-}"
[ -n "$TEAM" ] || { echo "Set GLASS_TEAM to your team's ID (developer.apple.com ▸ Account ▸ Membership details)." >&2; exit 2; }
BUNDLE="${GLASS_BUNDLE:-app.glass.ios}"
FULL=$(sed -n 's/^ *MARKETING_VERSION: "\(.*\)"/\1/p' project.yml | head -1)
VERSION="${FULL%%-*}"
BUILD="${GLASS_BUILD:-$(sed -n 's/^ *CURRENT_PROJECT_VERSION: "\(.*\)"/\1/p' project.yml | head -1)}"
[[ "$VERSION" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || { echo "Can't make a version Apple takes out of \"$FULL\"." >&2; exit 1; }

OUT="$HERE/build/testflight"
ARCHIVE="$OUT/Glass-$FULL.xcarchive"
mkdir -p "$OUT"

# An API key signs in for both steps; otherwise it's the account in Xcode's settings.
AUTH=()
if [ -n "${ASC_KEY_ID:-}" ] && [ -n "${ASC_ISSUER_ID:-}" ] && [ -n "${ASC_KEY_PATH:-}" ]; then
  AUTH=(-authenticationKeyPath "$ASC_KEY_PATH" -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID")
fi

# What went wrong, in Apple's words, from a log that's mostly something else.
why() {
  grep -E "error:|ITMS-|No Accounts|No profiles|requires a provisioning profile|No signing certificate|is not available|doesn't include|does not support|does not have permission|Personal development teams|session has expired|Failed Registering|No provider associated" "$1" | sed -E 's/^[[:space:]]+//' | cut -c1-300 | sort -u | tail -15 >&2
  if grep -qE "does not have permission to create|No provider associated with App Store Connect" "$1"; then
    echo "Apple doesn't know team $TEAM as a paid Apple Developer Program team that this Mac is signed in to: see docs/BUILD.md ▸ TestFlight, 1." >&2
  fi
  if grep -q "cannot be registered to your development team because it is not available" "$1"; then
    echo "Another team has the bundle ID $BUNDLE: give this one its own with GLASS_BUNDLE (docs/BUILD.md ▸ TestFlight, 2)." >&2
  fi
  if grep -q "doesn't match the entitlements file's value for the com.apple.security.application-groups" "$1"; then
    echo "The team has no app group group.$BUNDLE for these two bundle IDs yet; Xcode doesn't make one from here (docs/BUILD.md ▸ TestFlight, 2)." >&2
  fi
}

if [ "$REUSE" = true ] && [ -d "$ARCHIVE" ]; then
  echo "==> Using the archive from the last run"
else
  command -v xcodegen >/dev/null && xcodegen generate >/dev/null
  echo "==> Archiving Glass $FULL as $VERSION ($BUILD), signed by team $TEAM"
  rm -rf "$ARCHIVE"
  xcodebuild -project Glass.xcodeproj -scheme Glass -configuration Release \
    -destination 'generic/platform=iOS' -archivePath "$ARCHIVE" \
    -allowProvisioningUpdates ${AUTH[@]+"${AUTH[@]}"} \
    DEVELOPMENT_TEAM="$TEAM" CODE_SIGN_STYLE=Automatic GLASS_BUNDLE="$BUNDLE" \
    MARKETING_VERSION="$VERSION" CURRENT_PROJECT_VERSION="$BUILD" archive \
    > "$OUT/archive.log" 2>&1 || { why "$OUT/archive.log"; echo "The archive failed: see ios/build/testflight/archive.log" >&2; exit 1; }
fi

cat > "$OUT/ExportOptions.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>method</key><string>app-store-connect</string>
  <key>destination</key><string>$UPLOAD</string>
  <key>teamID</key><string>$TEAM</string>
  <key>signingStyle</key><string>automatic</string>
  <key>manageAppVersionAndBuildNumber</key><true/>
  <key>testFlightInternalTestingOnly</key><$INTERNAL/>
  <key>uploadSymbols</key><$SYMBOLS/>
</dict>
</plist>
PLIST

if [ "$UPLOAD" = upload ]; then echo "==> Signing for distribution and uploading to App Store Connect"; else echo "==> Signing for distribution"; fi
xcodebuild -exportArchive -archivePath "$ARCHIVE" -exportOptionsPlist "$OUT/ExportOptions.plist" \
  -exportPath "$OUT" -allowProvisioningUpdates ${AUTH[@]+"${AUTH[@]}"} \
  > "$OUT/export.log" 2>&1 || { why "$OUT/export.log"; echo "That failed: see ios/build/testflight/export.log" >&2; exit 1; }

if [ "$UPLOAD" = upload ]; then
  echo "Uploaded Glass $VERSION. App Store Connect ▸ your app ▸ TestFlight shows it once Apple has processed it (5 to 30 minutes)."
else
  echo "Signed: $(ls "$OUT"/*.ipa 2>/dev/null | head -1)"
fi
