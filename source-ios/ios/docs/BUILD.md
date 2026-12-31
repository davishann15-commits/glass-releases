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

## TestFlight

```sh
GLASS_TEAM=<team id> ios/scripts/testflight.sh              # archive, sign, upload
GLASS_TEAM=<team id> ios/scripts/testflight.sh --keep       # stop before uploading
GLASS_TEAM=<team id> ios/scripts/testflight.sh --internal   # internal testers only
```

archives the Release app signed by your team, has Xcode sign it again for distribution
and sends it to App Store Connect; the build shows under TestFlight once Apple has
processed it (5 to 30 minutes). What has to be there first:

1. **A paid Apple Developer Program team.** A free Personal Team can sign for your own
   iPhone but can't upload. Xcode has to know about it: Xcode ▸ Settings ▸ Accounts,
   where the team is listed without "(Personal Team)". Its ID is `GLASS_TEAM`
   (developer.apple.com ▸ Account ▸ Membership details). Without Xcode's account, an App
   Store Connect API key does: `ASC_KEY_ID`, `ASC_ISSUER_ID`, `ASC_KEY_PATH`.
2. **A bundle ID that team can have.** `app.glass.ios` unless `GLASS_BUNDLE` says
   another; the widgets are that with `.widgets` and the app group `group.` and that.
   A bundle ID belongs to one team: one that a free team has signed with stays that
   team's until its 7-day profile has run out. Xcode registers the two IDs itself the
   first time the script runs (`-allowProvisioningUpdates`), and that run then fails
   on the app group, which it doesn't make: at developer.apple.com ▸ Certificates, IDs
   & Profiles ▸ Identifiers, register an App Group `group.<bundle id>`, then for each of
   the two IDs, App Groups ▸ Configure, tick it, Save. Run the script again.
3. **The app in App Store Connect**, to upload: Apps ▸ + ▸ New App, iOS, a name nobody
   else on the App Store has, that bundle ID, any SKU. Apple's agreements have to be
   accepted there first.

**Versions.** Apple takes only numbers: `1.0.0-beta.25` goes up as 1.0.0, build 4 (the
project's build number; `GLASS_BUILD` for another). When App Store Connect already has
that build, Xcode raises the number itself. Settings in the app still says
1.0.0-beta.25: that comes from the core.

**Testers.** Internal testers are up to 100 people you've added to your team in App
Store Connect (Users and Access, any of Admin, App Manager, Developer, Marketing): they
get a build as soon as it's processed, and Apple doesn't review it. They have to be in
a group under TestFlight ▸ Internal Testing; one made with automatic distribution on
gets every upload without anyone adding it. External testers
(up to 10,000, by email or a public link) get it after Beta App Review, which holds
the first build of each version to the App Review Guidelines and needs a description,
a contact and a Spotify account the reviewer can sign in with. Expect that review to
object to Glass as it is: it plays Spotify with its own player instead of Spotify's
SDK, keeps songs for offline, saves songs from other services, and adds songs to the
Music app's library by itself (guidelines 5.2.2, 5.2.3, 2.5.1).

**What the upload states about the app.** `Glass/Resources/PrivacyInfo.xcprivacy`: no
tracking, nothing collected by the developer, and the two kinds of system call Apple
wants a reason for (its own settings; the dates of its own files and of the songs in
folders you picked). Apple's export question isn't answered in the project (no
`ITSAppUsesNonExemptEncryption`): Glass carries encryption code of its own (TLS, the
ciphers Spotify's protocol and device sharing use), so App Store Connect asks it for
each build ("Missing Compliance" under TestFlight), and testers get the build once
you've answered.

**What the listing says.** Glass is put forward as a music player that supports
Spotify, which is what it is, and not as a Spotify app or a remake of one; it has
nothing to do with Spotify the company, and the listing says so. The name in App Store
Connect is "Glass: Music Player" ("Glass Player" and "Glass Music Player" were other
apps' already; the icon still says Glass). The description for testers:

> Glass is a music player for iPhone and iPad with a look you can make your own: colors
> taken from the album cover, live lyrics, a visualizer, widgets and a Live Activity.
> It supports Spotify: sign in with a Spotify Premium account to play your library,
> your playlists and anything you search for. Glass is not made by or affiliated with
> Spotify.

**On the phone.** A TestFlight build is signed by another team than a sideloaded one,
so it doesn't install over it: delete that copy first (its sign-in and downloads go
with it). CarPlay's own screen still needs Apple's entitlement (below); with a paid
team it can now be asked for.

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

## CarPlay

What the car shows depends on how Glass was signed, because iOS gives an app an icon and
screens of its own in CarPlay only with an entitlement from Apple, and checks that in the
install's provisioning profile. Nothing in the app can get round it.

| Signed with | In the car |
|---|---|
| Any account, free ones included (an ordinary iPhone, iOS 17 and later) | No Glass icon. The car's own Now Playing screen shows the lyrics, line by line, as its picture (`CarCard`); from iOS 26 the Dashboard also has the line being sung as a Live Activity, and widgets: player, lyrics, up next, playlists (`GlassWidgets/`) |
| `com.apple.developer.carplay-audio` (a paid account Apple has approved for CarPlay audio) | All of that, and Glass as an app (`CarApp`): Listen, Lyrics and Up Next tabs, and a Now Playing screen with like, shuffle, repeat, lyrics and playlists |
| `com.apple.developer.carplay-maps` taken as written (TrollStore, a jailbroken iPhone, the simulator) | All of that, and a screen Glass draws itself (`CarScreen`) where a navigation app has its map |

**On an ordinary iPhone.** Play something in Glass, connect the car and open Now Playing.
Settings › In the car turns the lyrics picture and the Live Activity on and off. Widgets
are chosen on the phone, in iOS Settings › General › CarPlay › your car › Widgets. They
read what's playing from an app group (`group.` and the bundle ID), so whatever signs the
app has to keep its extension and make that group: Sideloadly and iloader do; leave
"remove app extensions" off. Without it the widgets say so, and the rest works.

**As an audio app.** With Apple's entitlement in your profile, build with

```bash
xcodebuild ... GLASS_BUNDLE=<your bundle ID> CODE_SIGN_ENTITLEMENTS=Glass/CarPlay/Glass-CarPlay-Audio.entitlements
```

Apple's rules for apps it approves say no lyrics on the car's screen; `CarApp.lyrics`
takes them out of it in one place.

**With the drawn screen.** `scripts/package-ipa.sh` signs the .ipa with the navigation
entitlement. The drawn screen takes no touches: what's pressed are CarPlay's own controls
around it (previous, play or pause and next at the side; Library, like and Look in the
bar), and a swipe across the screen skips, in cars that pass swipes on. Library is your
playlists and albums as CarPlay's list. Look is the layout (cover and lyrics, lyrics only,
cover only), the lyric size, album colors and the theme panel's presets.

To look without a car, debug builds take `-carScreen` (the drawn screen's layouts at a
car's proportions, on the phone) and `-carCard` (the lyrics picture), with `-demo` for
sample data. The simulators can't show CarPlay itself: `simctl` can
power their CarPlay display, but it stays black (iOS 26.0 and 27.2, Xcode 27.2). Xcode's
Device Hub has a CarPlay Simulator window, which needs an iPhone connected by USB.

CarPlay needs `UIApplicationSupportsMultipleScenes`, which also lets an iPad open more
than one Glass window. They share one player and one library.

## iPhone Duo

The foldable's simulator comes with Xcode 27.2's iOS 27.2 runtime. What to look at, and
how the layouts are chosen: ARCHITECTURE.md ▸ Layouts. The hinge and the orientation have
to be moved by hand (Device Hub's controls); UI tests run on it folded or unfolded, as it
was left. Most of them expect it upright. `NowLayoutUITests` works any way round
(`TEST_RUNNER_GLASS_TURN=left|right` lays a folded one on its side), and skips what's only
for a Duo elsewhere. `-coverOnly` and `-arrange` launch straight into those screens,
`-nowLayouts x` without the arrangements kept from before.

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
