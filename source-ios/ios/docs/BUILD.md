# Building Glass for iOS

## Requirements

- macOS with Xcode 26 (iOS 26 SDK) and its command-line tools. The app itself runs
  on iOS 17 and later (see "iOS 17 to 25" below).
- Rust (stable, edition 2024 toolchain as for the desktop) with the iOS targets:
  `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`
- XcodeGen (`brew install xcodegen`) — the Xcode project is generated from `ios/project.yml`.
- Disk: a debug simulator build of the Rust core takes about 3 GB under `ios/target/`,
  a release device build about as much again.

Nothing else is downloaded at build time beyond the crates in `ios/core/Cargo.lock`
(and LAME, which is built from `vendor/lame-3.100`).

## Simulator

```sh
cd ios
xcodegen generate                       # first, and after adding or removing Swift files
xcodebuild -project Glass.xcodeproj -scheme Glass -configuration Debug \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro' build
```

The first step of the Glass target, "Build Rust core", runs `scripts/build-core.sh` for
the platform and configuration being built: it compiles the Rust core, regenerates the
Swift bindings and the C header, and puts `libglass_core.a` in Xcode's build products
folder, where the target links it from. So ⌘B / ⌘R in Xcode, or `xcodebuild`, is all
that's needed, and switching between simulator and device needs nothing by hand.
(`build-core.sh sim|device|all debug|release` can also be run on its own to build the
core without Xcode.)

Run with sample data, no account and no network: launch arguments `-demo` (in the
scheme's Run options or `xcrun simctl launch <device> app.glass.ios -demo`). Other
launch arguments are listed in STATUS.md.

## Device

```sh
cd ios
xcodebuild -project Glass.xcodeproj -scheme Glass -configuration Release \
  -destination 'generic/platform=iOS' build
```

Installing on an iPhone needs signing: open `Glass.xcodeproj`, select the Glass target,
Signing & Capabilities, choose your team (a free Apple ID works for personal builds,
with 7-day profiles). The bundle ID is `app.glass.ios`; change it if your team can't
use it. No signing identity or team is stored in the repository.

### A jailbroken iPhone, or TrollStore

```sh
ios/scripts/package-ipa.sh      # -> ios/build/Glass-<version>.ipa
```

builds the same Release app without Apple's signing, signs it ad hoc with the
entitlements the Keychain needs (the Spotify sign-in is kept there), and packs it.
Install the .ipa with TrollStore, or on a jailbroken phone with AppSync Unified
(`appinst`, Filza, Sileo). An ordinary iPhone refuses an ad hoc app.

## iOS 17 to 25

The deployment target is iOS 17.0 (`project.yml`, and `IPHONEOS_DEPLOYMENT_TARGET` in
`scripts/build-core.sh` for the Rust core and LAME). After changing it, delete
`ios/target/`: Cargo doesn't rebuild Rust code for a new deployment target by itself,
and the linker then warns about every object built for the old one.

What the newer systems add is used where it's there, and has a stand-in before:

| | iOS 18 / 26 | Before |
|---|---|---|
| Word-by-word lyrics | each word is swept across as it's sung (a text renderer, iOS 18) | each word brightens in place, as with Reduce Motion |
| Apple's on-device translation | iOS 26 (a translation session that isn't tied to a view) | not offered: the core is given no translator, and Settings says so; the other translators work |
| Swiping a song into the queue | a UIKit pan on the row (iOS 18) | SwiftUI's drag, alongside scrolling and the swipe back |
| Page backgrounds | the navigation container's (iOS 18) | each page's own |
| Album colors behind the page | three discs under a live blur, growing out of the artwork | the same discs drawn already soft (gradients), fading in: on iOS 17 the blurred ones showed as plain circles |
| "Back to current line" in lyrics | the scroll view says when it's scrolled by hand (iOS 18) | a drag on the lyrics |
| Web sign-in sheet | `authenticate(using:callback:…)` (iOS 17.4) | the same sheet through the call that takes the scheme's name |

None of the stand-ins has been seen on a device older than iOS 26 by the UI tests,
which run on the iOS 26 simulator.

## Tests

```sh
# Rust: the core's own tests (host)
cd ios/core && cargo test --lib

# UI tests (simulator). The assistant tests need the mock OpenAI server, and
# LocalFoldersUITests a folder of songs in the simulator's Files › On My iPhone:
cd ios
python3 -I scripts/mock-openai.py 8765 build/mock-openai.log &
scripts/sim-files-fixture.sh <simulator UDID>
TEST_RUNNER_GLASS_SHOTS=$PWD/build/shots xcodebuild -project Glass.xcodeproj -scheme Glass \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test
```

Screenshots from the UI tests land in `build/shots/` (and in the result bundle).

Sharing for real, over this Mac's network, between the simulator and the desktop app
(both signed in as the demo account, which only demos have): build the desktop app
(`cargo build` at the top), then `scripts/live-share.sh <simulator UDID>`. It runs
`SharingLiveUITests` (skipped in the normal suite) and the desktop's `live_demo_computer`.

## Third-party notices

`python3 -I ios/scripts/licenses.py` regenerates `Glass/Resources/THIRD-PARTY.txt`
from the core's dependency graph (run it after changing dependencies).

## The desktop app

The desktop builds exactly as before (`cargo build` at the repository root). The shared
files differ on iOS only behind `cfg(glass_mobile)`, which the desktop's Cargo.toml
declares so it builds without warnings.
