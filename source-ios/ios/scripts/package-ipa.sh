#!/bin/bash
# Builds Glass for iPhone without Apple's signing and packs it as an .ipa, for a
# jailbroken iPhone or TrollStore (iOS 17 and later):
#   ios/scripts/package-ipa.sh            ->  ios/build/Glass-<version>.ipa
# The app and its widgets are signed ad hoc (no certificate) with the entitlements they
# need: the Keychain, where the Spotify sign-in is kept; the app group the widgets read
# from; and the one that puts Glass on a car's screen (Glass/CarPlay: Apple grants it
# only to navigation apps, so it works only where an ad hoc signature's entitlements are
# taken as written, which is these installs). Install it with TrollStore, or on a
# jailbroken phone with AppSync Unified (`appinst Glass.ipa`, Filza, Sileo's .ipa
# installer). On an ordinary iPhone, a sideloading tool (Sideloadly, iloader, AltStore)
# signs the same file again with your Apple ID: leave the app extensions in, they're the
# widgets. Or build and sign with Xcode (docs/BUILD.md).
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
# entitlements <bundle id> [more]: the rights of one of the bundles.
entitlements() {
  cat <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>application-identifier</key><string>$TEAM.$1</string>
  <key>com.apple.developer.team-identifier</key><string>$TEAM</string>
  <key>com.apple.security.application-groups</key><array><string>group.$BUNDLE</string></array>
  ${2:-}
</dict>
</plist>
PLIST
}
sign() {
  codesign --force --sign - --entitlements "$1" --timestamp=none "$2" >/dev/null 2>&1 || { echo "Couldn't sign $(basename "$2")" >&2; exit 1; }
}
entitlements "$BUNDLE.widgets" > "$STAGE/widgets.plist"
entitlements "$BUNDLE" "<key>keychain-access-groups</key><array><string>$TEAM.$BUNDLE</string></array><key>com.apple.developer.carplay-maps</key><true/>" > "$STAGE/app.plist"
echo "==> Signing ad hoc"
# What's inside first: the app's signature covers it.
sign "$STAGE/widgets.plist" "$STAGE/Payload/Glass.app/PlugIns/GlassWidgets.appex"
sign "$STAGE/app.plist" "$STAGE/Payload/Glass.app"

rm -f "$OUT"
(cd "$STAGE" && zip -qry "$OUT" Payload)
MIN=$(/usr/libexec/PlistBuddy -c 'Print :MinimumOSVersion' "$APP/Info.plist")
echo "Built $OUT ($(du -h "$OUT" | cut -f1 | tr -d ' '), for iOS $MIN and later)"
