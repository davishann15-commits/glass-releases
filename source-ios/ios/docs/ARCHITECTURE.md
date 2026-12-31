# Glass for iOS — architecture and feasibility

Baseline: glass-player `main` at b403e2a (1.0.0-beta.22), inspected 2026-10-23.
The port lives on the `ios` branch (worktree `~/glass-ios`); the desktop app keeps
building from the same tree.

## Shape

```
ios/
  core/        glass-core: a Rust staticlib (UniFFI) — the desktop's service code plus an iOS orchestrator
  bindgen/     host tool: UniFFI's Swift binding generator (pinned, own lockfile)
  Glass/       the SwiftUI app (App/, Platform/, Theme/, Views/, Resources/, Generated/ ← bindings)
  GlassUITests/ XCUITest UI tests (demo data + a local mock of OpenAI's API)
  project.yml  XcodeGen spec → Glass.xcodeproj (app, UI tests, the Glass scheme)
  scripts/     build-core.sh (Rust core + bindings, run by Xcode), licenses.py (third-party
               notices), mock-openai.py (assistant test server), make-ios-icon.swift
  docs/        this file, PARITY.md (the ledger), STATUS.md, VALIDATION.md, BUILD.md,
               screenshots/, audit/ (inventories of the desktop source)
```

### What is shared, and how

The desktop crate stays one package. `ios/core/src/lib.rs` includes the desktop's
service modules **by path** (`#[path = "../../../src/sp/mod.rs"] mod sp;` …), so both
apps build from one copy of: `api`, `auth`, `sp/` (Spotify's internal services),
`dsp`, `audio_out`, `viz`, `dj`, `downloads`, `local`, `playlists`, `share`,
`save_song/`, `lyrics/`, `ai/`, `config`, `model`, `theme_config`, `user_config`.
`engine.rs` is desktop-only; on iOS the same `Engine` / `EngineEvent` / `PlayMode`
interface is implemented by `ios/core/src/rustify_engine.rs` on the Rustify playback
stack (see "Playback on iPhone" below).

`ios/core/build.rs` sets `cfg(glass_mobile)`. The shared files differ on iOS in a
handful of places, each behind that cfg (the desktop declares it in `[lints.rust]`
check-cfg, so it builds without warnings):

| Shared file | iOS difference |
|---|---|
| `auth.rs` | Refresh token in the Keychain (via `platform::secrets()`), not `session.json`; `Auth::from_token` for the iOS sign-in |
| `config.rs` | Default music folder = the app's Documents |
| `save_song/mod.rs` | `default_dir()` = Documents ("On My iPhone › Glass") |
| `local.rs` | The egui cover loader is desktop-only; `LocalPlayer` uses rustify-audio's `StreamDecoder` + `Player` (cpal/AVAudioSession) instead of rodio |
| `theme_config.rs` | `Color32` from `ecolor` (egui's color crate) instead of `eframe` |
| `audio_out.rs` | `changed(gone)` split out of the poller so iOS route changes feed it; the poller is a no-op (AVAudioSession reports routes to Swift) |
| `engine.rs` | Not compiled on iOS: replaced by `rustify_engine.rs` (Rustify core/player/audio) and `rustify_connect/` (Rustify's same-account Spotify Connect receiver) |
| `dsp.rs` | Only `DspState`/`DspParams` are shared; `DspSink` is the desktop librespot sink. iOS applies the same six-band gains through rustify-audio's EQ |
| `dj.rs` | `Voice` decodes clips with rustify-audio and plays them through its cpal output; `on_track_start` is desktop-only |
| `viz.rs` | `install()` is a no-op (the librespot sample tap is gone on iOS) |
| `sp/mod.rs` | A rejected GraphQL hash is recovered from Spotify's web player (`web_player_queries`) instead of Spotify.app |
| `share.rs` | Discovery through DNS-SD (`core/src/bonjour.rs`) instead of mdns-sd; the device's name comes from the app (the Connect device name) |
| `ai/oauth.rs` | The loopback answers the sign-in sheet with `302 glass-ios://assistant-signed-in` (so it closes) instead of a "return to Glass" page |
| `lyrics/translate.rs` | Apple's translation through the app's Translation framework adapter instead of the macOS helper process |

Two pure-logic pieces moved out of desktop UI files so both apps share them:
`src/palette.rs` (album-color palette, from ui/album_colors.rs) and `src/local_index.rs`
(Local Files albums/sort keys, from ui/local_library.rs); the desktop re-exports them.

`window_fx` (window effects) is replaced by a three-function shim in `core/src/window_fx.rs`.

Vendored crates: the iOS core uses `vendor/librespot-core` (with Glass's iOS changes,
documented in its GLASS.md) for the shared data services: sign-in, `sp/`, lyrics,
downloads, and the DJ's voice clips. It no longer links librespot-playback,
librespot-connect or rodio. Playback on iOS is built from the vendored Rustify crates
in `vendor/rustify/`: `rustify-core` (PlayPlay key derivation and streaming),
`rustify-audio` (Symphonia decoding and the cpal output callback) and
`rustify-player` (queue, loading, transport loop). `vendor/rustify/vendor/symphonia-codec-vorbis`
is the patched Vorbis decoder Rustify carries.

### Playback on iPhone (Rustify stack)

`ios/core/src/rustify_engine.rs` keeps Glass's `Engine` API but does what librespot's
player used to do with the exact components Rustify uses:

- **Fetching** — `rustify-core`'s `SpClient::stream_audio_under_with` /
  `stream_release`: audio files + Client-Token, PlayPlay license for the chosen
  quality with lower-quality fallback, encrypted CDN download decrypted as it arrives
  into a cache entry, playable after the first 64 KB (`GrowingAudio`).
- **Queue & control** — `rustify-player`'s background `Player` thread: `PlayerCommand`
  in, immutable `PlayerState` snapshots out; `QueueModel` for queue/context/autoplay,
  shuffle and repeat; `start_pending` tries cache then download; `run_active` runs the
  25 ms transport loop and prefetches the next song early.
- **Sound** — `rustify-audio`: `StreamDecoder` decodes Ogg, FLAC, MP3, AAC and WAV
  with Symphonia; the decoder thread resamples and keeps pitch/tempo; the cpal output
  callback blends songs and applies the six-band EQ, volume and limiter. On iOS cpal
  uses CoreAudio's AVAudioSession/RemoteIO backend.
- **Connect presence** — `ios/core/src/rustify_connect/` is Rustify's same-account
  receiver: registers this iPhone with Spotify Connect, publishes `PlayerState`, and
  applies remote pause/resume/seek/skip/shuffle/repeat/transfer/queue commands to the
  Rustify player.

Glass's settings feed the stack: streaming quality → `AudioQuality`, EQ/mono →
rustify-audio's six-band EQ and channel averaging, normalization/loudness →
Rustify's `VolumeLevel`, autoplay → Rustify's autoplay. The phone's hardware volume stays the volume, so the output runs at full
scale as before. The audio cache is the decrypted rustify cache in
`<Caches>/audio/rustify`; the older encrypted librespot cache is still what the
Downloads page writes, and isn't consumed by the Rustify player yet. The old
librespot Connect narration hook for the DJ's spoken lines isn't emitted on iOS.

### The iOS orchestrator (replacing the desktop `App`)

The desktop `App` (src/app.rs) is egui's immediate-mode state: every frame reads it
and asks for data. It isn't compiled for iOS. `core/src/app.rs` (`MobileApp`) ports its
non-UI logic function by function (same actions, fallbacks, retries and toast wording;
comments name the desktop function):

- **Flow**: Swift calls `GlassCore` methods → `Msg::Act(Action)` into an `mpsc` channel →
  the **actor thread** (`glass-actor`) owns all state and applies messages in order →
  async work runs on a 2-worker tokio runtime and answers with `Msg`s → after each batch,
  `publish()` builds what Swift shows and sends only what changed (`CoreEvent`s).
- **Data**: `want(path)` / `want_all(path, cap)` exactly as the desktop (5-min TTL with
  background refresh, 20 s retry after a failure, invalidation by substring, eviction of
  pages unused for 10 min except Your Library). Page builders (`views.rs`) read the same
  paths as the desktop pages and produce typed `PageModel`s (header + blocks).
- **Subscriptions**: a SwiftUI page calls `subscribe(route)` on appear and `unsubscribe` on
  disappear; the actor rebuilds subscribed pages after each batch and emits only changed ones.
- **Events** (`bridge.rs` `CoreEvent`): Account, Playback, Queue, Devices, Library, Page,
  Saved (heart/follow flags), Toast, Navigate, Left, ShowNowPlaying, PlaysElsewhere
  (Spotify gives the account no keys: the notice, and *Open Spotify*), Lyrics, Theme,
  AlbumColors, Settings, Local, TagsSaved, Saves, Share, AppleMusic, Assistant, OpenSignIn,
  OpenAssistantSignIn, SignedOut. Pull-style data (the Activity page, file export/import)
  is an async call answered by the actor through a oneshot channel.
- **Feature modules**, each the desktop's logic on `MobileApp` with its model for Swift:
  `lyrics_app` (lookups, picker, translation), `colors_app` (album colors), `theme_app`
  (theme.toml, export/import), `settings_app`, `local_app` (Local Files, tags, imports),
  `save_app` (Save as M4A/MP3), `share_app` (+ `bonjour`), `assistant_app` (the
  desktop's assistant_app.rs), `activity_app`.
- **iOS-only module** `apple_music/` (Add to Apple Music, ported from ByeTunes):
  `device.rs` reaches the phone's own device services through LocalDevVPN with the idevice
  crate (lockdown before iOS 26.4, a RemotePairing tunnel after), `library.rs` edits a
  copy of MediaLibrary.sqlitedb with rusqlite on the system's SQLite (`libsqlite3.tbd`),
  `song.rs` reads the files with lofty, `mod.rs` runs it on the core's runtime and
  publishes `AppleMusicModel`. The pairing file lives in the Keychain.
- **Position** isn't streamed: `PlaybackModel` carries `position_ms` and `position_at`
  (Unix ms); Swift extrapolates while playing. A local file's position is only re-sent
  when it jumps (seek, track change, pause), so playing produces no per-tick events.
- **Visualizer**: Swift polls `visualizer_bands(n, sensitivity, smoothing)` at display rate
  only while the visualizer is on screen; it returns the desktop analyser's bands from
  the real output tap (empty when nothing plays on this device).

### The bridge

UniFFI 0.32 (proc-macros, library-mode bindgen). Chosen over a hand-written C ABI
because the API is wide (≈80 calls, ≈30 records/enums) and UniFFI gives typed Swift
records and enums (Equatable/Hashable, usable directly as SwiftUI navigation values),
error enums, foreign traits for callbacks, and it catches Rust panics at every exported
call (they never unwind into Swift).

- Ownership: `GlassCore` is an `Arc` object held by the Swift `Store`. Records are copied
  across. Swift implements three foreign traits: `CoreListener` (events), `Keychain` and
  `Translator` (Apple's on-device translation).
- Threads: Swift → Rust calls only enqueue (never block on I/O). Rust → Swift events
  arrive on the actor thread; `Store.Listener` hops them to the main actor, and only the
  main actor mutates the store. The listener holds the store weakly.
- Shutdown: `shutdown()` sends `Msg::Shutdown`, joins the actor (settings are saved).
- Panics: caught by UniFFI on exported calls; the actor and tokio tasks run on their own
  threads (a panicking task answers its request through `Answer`'s drop guard, as on the desktop).

### Build

`ios/scripts/build-core.sh [sim|device|all] [debug|release]`: `cargo build --locked` for
`aarch64-apple-ios(-sim)` (iOS 17.0 deployment target; BUILD.md lists what stands in before iOS 18 and 26), UniFFI bindings from the built
library, the C header + module map in `ios/build/headers` (`SWIFT_INCLUDE_PATHS`). Xcode's
"Build Rust core" phase runs it first for the platform and configuration being built and
it copies `libglass_core.a` into `$(BUILT_PRODUCTS_DIR)`, declared as the phase's output;
the target links it from there as a build product, so the linker re-runs when the core
changes and a build always gets that platform's library. (An XCFramework was used at first;
Xcode reads an XCFramework before any build phase runs, so after building for one platform
a build for the other found no library for it.) `xcodebuild`/⌘B is all that's needed.
macOS deployment variables are unset in the script so they can't leak into the iOS
cross-builds. `ios/core/Cargo.lock` pins every crate (seeded from the desktop's lock).

LAME (MP3 encoding) is built from `vendor/lame-3.100` by `core/build.rs` for the iOS
target and linked statically (see PARITY.md, "LAME on iOS", for the licensing difference
from the desktop's separate dylib).

## Platform adapters (Swift)

| Concern | Desktop | iOS |
|---|---|---|
| Audio output | rodio/cpal → CoreAudio default device | rodio/cpal → **RemoteIO** (cpal's iOS host); `AVAudioSession` `.playback`/`.longFormAudio`, background audio mode |
| Following the output | polls the default device name each second | `AVAudioSession.routeChangeNotification` → `audio_route_changed(gone)`; `.oldDeviceUnavailable` pauses |
| Interruptions | — | `interruptionNotification` → pause; resume only with `.shouldResume` and only if it was playing |
| Media keys / Now Playing | souvlaki | `MPNowPlayingInfoCenter` + `MPRemoteCommandCenter`; Play/Pause idempotent; claimed only while this device plays |
| Secrets | session.json 0600 + keyring | Keychain, `AfterFirstUnlockThisDeviceOnly` (refresh while locked; not in backups) |
| Sign-in | browser + librespot-oauth loopback | `ASWebAuthenticationSession` (shared browser session) + the core's loopback listener on the registered redirect, `state` checked, PKCE; listener answers `302 glass-ios://…` to close the sheet |
| Window blur | private CGS call / NSVisualEffectView | none: the app draws its own depth (`GlassBackground`, materials on panels) |
| Fonts | SF Mono from disk | the system monospaced design (SF Mono, ships with iOS, Dynamic Type) |
| Files | folder pickers, ~/Music/Glass | Documents (shown in the Files app) as Glass's folder; document-picker imports copied into Documents/Imported; folders picked in Files kept as security-scoped bookmarks; drag and drop onto the window |
| mDNS | mdns-sd raw multicast sockets | Bonjour through `dns_sd` (DNSServiceRegister/Browse/Resolve/GetAddrInfo on a dispatch queue; no multicast entitlement needed); `NSBonjourServices` + local-network permission |
| Translation | Swift helper process | Translation framework in-app (`AppleTranslator`) |
| Notifications | notify-rust | `UNUserNotificationCenter` (`TrackNotifier`) |
| The car | — | a CarPlay scene (`CarPlaySceneDelegate`) beside SwiftUI's window scene, sharing the one `Store` (`Store.shared`); `CarScreen` drawn in the navigation window, CarPlay's own buttons and lists around it. The core counts as in front while either shows (`Store.inFront`) and looks lyrics up while either shows them (`Store.showsLyrics`) |
| The car, without Apple's entitlement | — | `CarDisplays` follows the core's events (not views, which stand still while the phone is locked) and keeps three things current: the Now Playing picture (`CarCard`, Core Graphics and software Core Image, since iOS stops background apps that use the GPU), the Live Activity and the widgets' snapshot in the app group. Widget buttons come back as `CarCommand`s, run in the app's process |
| Keyboard | egui key handling | SwiftUI `keyboardShortcut`s (`KeyCommands`) for a hardware keyboard |
| Assistant sign-in | system browser + loopback on 127.0.0.1:1455 | `ASWebAuthenticationSession` + the same loopback in the core, sheet closed by a `glass-ios://` redirect |

## Layouts

One shell (`RootView`) and one Now Playing (`NowPlayingView`) change shape with the window;
nothing asks what device it is. They use the size class, the window's own size, and on an
iPhone Duo two more things from the system (`Platform/Fold.swift`, iOS 27.1 and later):

- **the crease** (`GeometryProxy.fold`): where it runs through a view, and whether the
  phone is half folded now. Nothing that's read or touched lies across it.
- **the strip** (`\.strip`): the Duo keeps the clock and signal in a column at one side
  of the screen. `StripBar` uses the rest of that column for Glass's tabs, and in Now
  Playing for lyrics, queue, playlist, devices and visuals, in place of the bottom bar,
  the rail and the row of chips. The buttons stay clear of the camera's hole, which is at
  the strip's bottom when the folded phone lies on its side (`GeometryProxy.camera`; the
  system gives it only to a view that reaches the screen's edge).

| Window | Shell | Now Playing (`Spread`) |
|---|---|---|
| iPhone upright | bottom bar | `stack`: controls above the pane |
| Duo folded | strip | `brief`: one line of song and transport, then the pane; on its side, `side` with a small cover |
| Duo unfolded, held like a book | strip; the library's list and the open playlist on a page each, the assistant on the right page | `side`: cover and controls on the left page, the pane on the right |
| Duo unfolded upright | rail | `deck`: the pane above, the controls below it |
| Duo half folded on a table | rail | `deck` with a stage: the lyrics on the half that stands, the controls on the half that lies flat |
| iPad, iPhone on its side | rail; list and detail from 640 pt | `side` |

The parts keep their identity from one shape to the next (`SpreadLayout` places the same
two views), so folding or resizing keeps the pane, the scroll position in it and the song.
The library's open playlist moves between the detail side and a page of its own.

**The cover and controls only** (`Store.coverOnly`): tapping the cover, or the lit button
of the pane that shows, puts the pane away; the cover again, or any pane's button, brings
it back. On an iPhone that's the large artwork; wide screens and a Duo have an arrangement
for it. A Duo remembers it for each way of holding it, elsewhere it lasts while Now
Playing is open.

**Arranging it yourself** (iPhone Duo; Now Playing ▸ ⋯ ▸ Arrange this screen, or Settings ›
iPhone Duo). A `NowLayout` is a list of pieces (cover, title, seek bar, buttons, volume,
lyrics/queue/playlist panel, its buttons, up next, visualizer, close, menu), each with a
place in fractions of the screen. `Board` shows one. `BoardEditor` changes one: drag a
piece to move it, its handles to resize it (a cover stays square), × to take it away; edges
catch on the margins, the middle, the crease and each other. The tools are on the strip, or
beside the clock where there's none: add, switch between the screen with the pane and the
one without, undo, reset, done. Close and the menu can be moved but not removed.

`NowLayouts` keeps them (UserDefaults, `nowLayouts`), one for each `Posture` (folded; folded
on its side or as a tent; open; open and upright; half folded as a book; half folded on a
table) and each of the two screens. Without one of your own, a half-folded screen uses the
one for the same screen flat if nothing in it would lie across the crease, else Glass's.

## Feasibility findings (evidence so far)

| Question | Finding | Evidence |
|---|---|---|
| Does the shared Rust (librespot 0.8 + patches, reqwest/rustls, native-tls, symphonia, lofty, snow, mdns-sd, keyring, LAME) build for iOS? | Yes, after one librespot-core change (sysinfo) and the cfg gates above | `cargo check`/`build` for `aarch64-apple-ios` and `-sim` |
| Swift ↔ Rust calls and Rust → Swift events | Work | Simulator: `pong … from Rust thread glass-core` |
| Local audio through the shared player on iOS | Works: AAC M4A decoded by symphonia, played via rodio → cpal → RemoteIO, position advancing in real time | Simulator: position 3063 → 5143 ms over ~2 s |
| Whole app (core actor + SwiftUI store + pages) | Works in demo mode | Simulator screenshots (Library, playlist, artist, Home, Now Playing) |
| Spotify from the iOS build (TLS, access point, login5, spclient, GraphQL, Connect) | Works: premium account read, 52 playlists and 1,693 Liked Songs via spclient, GraphQL search and Browse answered (built-in hashes valid), Connect observer, and Spotify listed the iOS device in Connect | Simulator, debug probe (`-probeSpotify <desktop credentials.json> -probeEngine`), 2026-10-23; read-only, your desktop login reused without refreshing any token |
| Standalone Spotify playback (librespot → DSP → rodio → RemoteIO) | Works: a Liked Song decoded and played (volume 0, ~8 s, only because nothing else was playing), output tap live | Simulator probe `-probePlay` |
| Spotify sign-in on iOS | Implemented (PKCE, state checked, loopback + custom-scheme close). The full sign-in needs you to enter your credentials in the sheet | Unit tests: wrong `state` refused, stray requests ignored |
| Background / lock-screen playback, route changes, interruptions | Configured (audio background mode, session, remote commands); **needs a real device** | — |
| Bonjour discovery without the multicast entitlement | Works: DNS-SD registers `_glass-files._tcp` with the desktop's TXT and resolves peers | Simulator `-probeBonjour`: found a service registered on the Mac with `dns-sd -R`; the Mac's `dns-sd -B` saw the app's |
| GraphQL hash rotation on iOS | Handled: current hashes read from Spotify's web player | Simulator `-probeHashes`: all five found, equal to Spotify.app 1.3.6's |
| The assistant's loop on iOS (tools, previews, approvals, save, undo) | Works against a mock of OpenAI's API | UI test `testAssistantPreviewSaveAndUndo` + request log (no file paths sent) |
| ChatGPT sign-in sheet on iOS (sheet → loopback → back to the app → code exchange) | Works against the mock; the real flow needs your ChatGPT account | UI test `testAssistantSignInPlumbing` |

Notes: UniFFI's own `async_runtime = "tokio"` wrapper doesn't run librespot's futures
properly (timers never fired); async exports spawn onto the core's runtime and await the
join handle instead (`GlassCore::debug_probe_spotify`).

### Provider and distribution constraints (not technical blockers for a personal build)

- **Spotify**: Glass signs in with Spotify's desktop client ID (as the desktop app and
  librespot do), uses Spotify's internal services, and plays through librespot. Spotify's
  Developer Terms don't allow any of that for third-party apps; the README already says
  Glass is for personal use. The same holds on iOS. App Store distribution of a librespot
  player would also conflict with App Review (third-party service terms). The client ID is
  still configurable (`settings.json` → `client_id`), as on the desktop; a registered client
  of your own would need `http://127.0.0.1:8898/login` registered and may not be granted
  the `streaming` scope for librespot's login.
- **GraphQL query hashes**: the desktop recovers rotated hashes by reading an installed
  Spotify.app. An iOS app can't read another app's bundle, so iOS reads the same
  declarations from Spotify's public web player (open.spotify.com and its scripts on
  open.spotifycdn.com) when a hash is refused, and keeps them in `queries.json` as the
  desktop does. Verified 2026-10-23 (all five current hashes found). If Spotify changes how
  its web player declares queries, the pages that need them show errors, not silence.
- **Spotify's official iOS SDK (App Remote)** wasn't used: it plays through the Spotify app,
  which would lose Glass's own decoding (EQ, mono, visualizer tap, local files in playlists,
  encrypted downloads, the DJ continuation) and background ownership.
- **Save songs (JioSaavn / YouTube Music)**: App Review requires authorization from the
  source for media download features; Glass has none. It can work in a personal build; it
  is not distributable through the App Store as is.
- **ChatGPT plan sign-in**: the desktop registers itself dynamically with OpenAI's agent
  sign-in (`client_id=dynamic_agent_client`, loopback redirect on 127.0.0.1:1455, PKCE,
  JWKS-verified ID tokens, plan scope `chatgpt.tokens.use.direct`). iOS runs the same flow
  with the same loopback inside the app while the sign-in sheet is up. The app side is
  verified against a mock server; whether OpenAI's real sign-in accepts it needs your
  account and wasn't tried. The API-key path doesn't depend on it.
