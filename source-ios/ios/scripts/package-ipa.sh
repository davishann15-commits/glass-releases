#!/bin/bash
# Builds Glass for iPhone without Apple's signing and packs it as an .ipa, for a
# jailbroken iPhone or TrollStore (iOS 17 and later):
#   ios/scripts/package-ipa.sh            ->  ios/build/Glass-<version>.ipa
# The app is signed ad hoc (no certificate) with the two entitlements it needs
# to use the Keychain, where it keeps the Spotify sign-in. Install it with
# TrollStore, or on a jailbroken phone with AppSync Unified (`appinst Glass.ipa`,
# Filza, Sileo's .ipa installer). An ordinary iPhone refuses an ad hoc app: build
# and sign with Xcode there (docs/BUILD.md).
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"   # ios/
cd "$HERE"
VERSION=$(sed -n 's/^ *MARKETING_VERSION: "\(.*\)"/\1/p' project.yml | head -1)
DERIVED="$HERE/build/ipa-derived"
OUT="$HERE/build/Glass-$VERSION.ipa"
# Any ten letters and digits do for a team: nothing checks them against Apple.
TEAM=GLASSADHOC
BUNDLE=app.glass.ios

command -v xcodegen >/dev/null && xcodegen generate >/dev/null
echo "==> Building Glass $VERSION for iPhone (Release, unsigned)"
xcodebuild -project Glass.xcodeproj -scheme Glass -configuration Release \
  -destination 'generic/platform=iOS' -derivedDataPath "$DERIVED" \
  CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO CODE_SIGN_IDENTITY="" build \
  > "$HERE/build/ipa-build.log" 2>&1 || { tail -30 "$HERE/build/ipa-build.log" >&2; echo "The build failed: see ios/build/ipa-build.log" >&2; exit 1; }

APP="$DERIVED/Build/Products/Release-iphoneos/Glass.app"
[ -d "$APP" ] || { echo "No app at $APP" >&2; exit 1; }

STAGE=$(mktemp -d)
trap 'rm -rf "${STAGE:?}"' EXIT
mkdir -p "$STAGE/Payload"
cp -R "$APP" "$STAGE/Payload/Glass.app"
cat > "$STAGE/entitlements.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>application-identifier</key><string>$TEAM.$BUNDLE</string>
  <key>com.apple.developer.team-identifier</key><string>$TEAM</string>
  <key>keychain-access-groups</key><array><string>$TEAM.$BUNDLE</string></array>
</dict>
</plist>
PLIST
echo "==> Signing ad hoc"
codesign --force --sign - --entitlements "$STAGE/entitlements.plist" --timestamp=none "$STAGE/Payload/Glass.app" >/dev/null 2>&1 || { echo "Couldn't sign the app" >&2; exit 1; }

rm -f "$OUT"
(cd "$STAGE" && zip -qry "$OUT" Payload)
MIN=$(/usr/libexec/PlistBuddy -c 'Print :MinimumOSVersion' "$APP/Info.plist")
echo "Built $OUT ($(du -h "$OUT" | cut -f1 | tr -d ' '), for iOS $MIN and later)"
