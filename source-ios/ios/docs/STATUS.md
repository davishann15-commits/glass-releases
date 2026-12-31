# Glass for iOS — work log

Running record of what's built and verified, newest last. The parity ledger
(PARITY.md) has the per-feature status; this file is the narrative and the next steps.

## 2026-10-23

- Audit: four inventories of the desktop source in `docs/audit/` (UI surface, settings/theme/config,
  services, lyrics/assistant).
- Worktree `~/glass-ios`, branch `ios` (from main b403e2a). Nothing committed yet.
- Shared-code changes for iOS (desktop still `cargo check --all-targets` clean):
  `cfg(glass_mobile)` gates in auth.rs, config.rs, local.rs, save_song/mod.rs, theme_config.rs,
  lyrics/translate.rs; `audio_out::changed`; `Sp::connect_cached` for the debug probe;
  `src/palette.rs` split out of ui/album_colors.rs (pure palette code shared by both apps);
  vendored librespot-core: sysinfo → sysctl on iOS, presents as macOS.
- Core (`ios/core`): bridge (UniFFI), actor (`app.rs`, port of desktop App logic), views
  (page builders), publish (diffed events), demo fixtures, iOS Spotify sign-in, lyrics +
  translation (`lyrics_app.rs`), theme model (`theme_app.rs`), album colors (`colors_app.rs`),
  settings/config/status models (`settings_app.rs`), platform traits (Keychain, Translator),
  debug probe (`probe.rs`).
- App (`ios/Glass`): Store, Look (tokens, album accent via environment), components, shell
  (bottom bar / rail), player bar, Library, pages (header + blocks), menus, Search, Now Playing
  (compact controls + panes; large-art mode), lyrics view (word/line/plain, picker, footer,
  translation note + download), visualizer, Settings (all applicable sections, EQ curve),
  theme panel, sheets, sign-in + ASWebAuthenticationSession, AudioSession/NowPlaying/remote
  commands, Keychain, Apple Translation adapter.
- Verified in the simulator: bridge proof; local M4A playback via RemoteIO; demo screens;
  Spotify probe (session, spclient, GraphQL, Connect device listed) and volume-0 Spotify
  playback through RemoteIO; Spotify's authorize page loads in the sign-in sheet.

- Phase 5 (local music): Local Files (Glass's folder in Documents, Files imports, folders
  from Files as bookmarks, the six views, tag editor), local playlists, "Add local files…",
  drag and drop, Save as M4A/MP3 (LAME on iOS), sharing with Glass on your other devices
  (Bonjour through DNS-SD + the shared Noise protocol; pairing dialog; Send to ▸; get missing).
- Phase 6: the assistant (desktop assistant_app.rs ported; panel as sheet/inspector;
  Settings; ChatGPT sign-in sheet; API key straight to the Keychain), lyrics translation by
  the assistant, Activity, the command sheet and keyboard shortcuts, featured artists,
  discography chips, "Only visible to you", clear recent searches, download progress,
  theme/config export and import, track-change notifications, open-source licenses,
  drag-to-reorder playlists and drag-onto-folder, GraphQL hash recovery from Spotify's web
  player, Save songs settings.
- Phase 7: XCUITest target (7 tests, demo data + a mock of OpenAI's API), the core's Rust
  tests on the host (LAME built for macOS too), docs (BUILD.md, VALIDATION.md, ledger,
  architecture), screenshots, icon generator fixed (it produced a black icon).
- Fixes found on the way: iOS no longer writes librespot's reusable login to a file (the
  engine signs in with a fresh token each start); a stray one left by the earlier probe in the
  simulator was deleted. Settings rows merged their controls into one VoiceOver element
  (chips and buttons couldn't be reached separately); switches now carry their labels.
  The web-player chunk-map parser dropped the map's last entry.

- Final checks (2026-10-23): 7/7 UI tests pass; core Rust tests 212/212; desktop
  `cargo check --all-targets` clean, `cargo test` 268/268, `cargo build` succeeds; iOS
  Release build for devices succeeds (unsigned).
- Built-in GraphQL hashes updated to Spotify.app 1.3.6's (`searchDesktop`, `userTopContent`),
  verified read-only against Spotify first; this fixed the one failing test in both suites.
- The audio session is now released 35 s after playback stops here (after the local player
  lets its output go), so other apps can resume and iOS can suspend Glass.

## 2026-10-23 (later): theme manager, album colors everywhere, gestures, covers

- Theme manager rebuilt: it didn't work (choice values were sent quoted, so the core
  refused every align/position/animation/style edit; sliders only applied on release; it
  covered the app; no way to change text size, corners, spacing or motion; [colors] from
  theme.toml were ignored on iOS). Now: live preview, presets, every theme.toml value Glass
  draws with, live preview while dragging (`preview_theme_value`), album colors tab.
- Album colors can apply everywhere (choice kept on the device): every page's background
  takes the wash and the accent follows the cover, with the desktop's 1.4 s bloom.
  Pages now sit on Glass's own glass (the navigation containers painted plain black).
- Gestures: player bar (tap/swipe up → Now Playing, left/right → next/previous, hold →
  menu), Now Playing as an overlay you pull down to close, artwork swipe/double-tap,
  song rows swipe left to queue. Swipe back already worked from anywhere (verified).
- Covers: one download per image (300 MB disk cache across launches), any decoded size
  stands in at once, the playing and next songs' covers prefetched, crossfade on change,
  the player bar's cover is the 300 px one (was 64 px, soft); album colors use the cover
  that was prefetched for them (they missed it before).
- Tabs are a `TabView` with its bar hidden: inactive tabs were still read by VoiceOver.
- Checks: 11/11 UI tests; core Rust tests 214/214; desktop `cargo check --all-targets` clean.

- Add to Apple Music (2026-10-23, iOS only): a stripped-down port of ByeTunes
  (EduAlexxis/ByeTunes, MIT) in `core/src/apple_music/` + `AppleMusicSheet.swift`. Local
  Files gets a picking mode and "Add to Apple Music" on songs, albums and local playlists;
  the sheet takes a pairing file (Keychain), shows progress, Stop and the result, and can
  put back the library from before the last change. idevice and rusqlite added to the
  core (libsqlite3.tbd linked; `_remotepairing._tcp` declared for Bonjour). Verified:
  iOS and simulator builds, 10 core tests, 2 UI tests on demo data. Not verified: anything
  on a real iPhone (see VALIDATION.md item 14).
- 2026-10-24, first try on a real iPhone: Check connection worked; Add crashed the app.
  Cause (from the Debug build's stack frames, no crash log): unoptimized async frames on the
  add path (`run` 297 KB, `connect` 402 KB, `Device::connect` 213 KB, `tunnel` 171 KB, then
  idevice's RSD/XPC handshake ~400 KB) overflowed the core runtime's 2 MB worker stack;
  Check uses ~300 KB less. Apple Music jobs now run on their own thread (16 MB stack,
  current-thread runtime). Measure frames with an arm64 disassembly of the prologues
  (`sub x9, sp, #N, lsl #12` before a probe loop).

## 2026-10-24: lyrics translation on iOS

- Why it seemed not to work: translation is off until 文A is tapped, and Apple's engine needs
  the two languages downloaded first; that was a small link at the top of the lyrics. The
  iOS Simulator can't translate at all (`-probeTranslate`: 47 languages listed, every pair
  "unsupported"), while the same calls translate on macOS 26, so the code path is sound.
- Now: 文A asks for the download at once when it's needed, then translates; a clear
  [download Japanese → English] button stays in the lyrics view; the note has its own line.
- Fixed: the lyrics footer pushed Now Playing off the screen in "+ translation" mode (two
  rows when one doesn't fit).
- UI test with a stand-in translator (`-mockTranslate`) checks both display modes.
- Tests now run on their own simulator ("Glass Translate Test", `ios/build/sim-id-tr`) with
  `ios/build/DerivedData-tr`: another session tests on the first one at the same time, and
  two runs on one simulator kill each other.

- 2026-10-24: "after a while in the background playback stops: Internal error { channel
  closed }" (all versions). Cause: librespot-connect reported a dead Connect task
  (`SessionDisconnected`) only after two requests to Spotify succeeded, so when the
  network or session was what died the app never heard and kept a dead engine. Fixed in the
  vendored librespot-connect (reported at once; Shutdown always ends the task) and the
  shared engine (one report per engine from either sign; `Engine::running`). iOS replaces a
  dead engine before commands and on return to the foreground, resumes what was playing,
  and asks iOS for background time while reconnecting. Desktop: restarts reliably now.
- Queue (iOS): sections, ≡-handle reordering (this iPhone and Local Files), swipe to queue in
  Now Playing and on Local Files songs while they play (`QueueUITests`). Desktop
  `cargo check --all-targets` clean and `cargo test` 268 pass; core 225 pass.

## 2026-10-24: "Operation not permitted" on a device

- theme.toml and config.toml were kept in ~/.config/glass. On iOS ~ is the app container's
  root, which an app may not write (only Documents, Library, tmp); the simulator doesn't
  enforce it. So on an iPhone every change saved to those files failed: 文A, the lyrics
  settings, the theme manager, the assistant's settings. They're in Library/Application
  Support/Glass now (with the rest of Glass's data); files from the old place move over at
  launch. Checked by making the simulator container's root read-only (as on a device) and
  running the tests that save settings (`testLyricsTranslation`, `testThemeManager`): both pass.

## 2026-10-25: loudness, polish, sharing without pairing

- Quiet audio: Glass's own volume (default 70 %) went through librespot's soft mixer, whose
  log curve put 70 % at −18 dB, under the iPhone's volume. On iOS the audio now goes out at
  full scale (`mixer::NoOpVolume`; Local Files and the DJ's voice too) and the volume is the
  iPhone's own (`Platform/SystemVolume.swift`: the rail and mute set it through a system
  volume view; the side buttons move the rail; Connect is told; another device's change moves
  it). Normalization stays as Spotify's default (Normal).
- The bottom bar was a flat 92 % of the theme's base color; it's the pages' glass now (theme
  and album colors).
- Now Playing ▸ playlist opens on the song that's playing and follows it; songs swipe right to
  join the queue (and left), as in Spotify (`queueSwipe` environment: pages keep left only,
  since a rightward swipe goes back there).
- Sharing with your other devices (shared `share.rs`, protocol 4): no pairing or code. Devices
  signed in to the same account (a secret from its username and email, proved per Noise
  handshake, never sent) find each other by themselves; Local Files lists them; a device's songs
  can be browsed and the ones picked fetched (`List`/`Get`, `DeviceLibraryScreen`). On by
  default (settings version 2 turns it on once). The desktop answers and sends; its pairing
  dialog and paired list are gone.
- No raw errors on screen: `core/src/errors.rs` turns Web API, network and player errors into a
  few plain sentences, or nothing when Glass recovers by itself (a refused load or queue move
  now replaces the engine instead of showing "Internal error { channel closed }"; queue polling
  errors aren't shown). Page loads, sign-in, lyrics, translation, downloads, the tag editor,
  theme imports, the assistant and Add to Apple Music say what happened in plain words; the
  details go to the log.
- Add to Apple Music's text rewritten (setup collapses once done; "Undo last add").
- From the audit: Edit song info works on local album pages; engine settings (quality,
  gapless, normalize, volume level, autoplay, device name) apply at once (a new engine carries
  on with the song); this iPhone shows as a phone in Spotify; lock-screen info, the audio
  session and volume follow playback from the store (views don't update in the background);
  song-change notifications don't banner while Glass is open; Settings lost the desktop-only
  rows (theme file paths, background effect, font, proxy, client ID, config.toml) and long
  notes; theme panel sections in words, dead "border"/"progress" rows gone; keyboard hints
  only with a keyboard; the assistant knows it's on a phone.
- Swiping back from a page's song rows (playlist, Liked Songs) had stopped working: the rows'
  swipe-to-queue drag (SwiftUI) took every sideways drag. It's a UIKit pan now that begins only
  the allowed way (`QueuePan`); `testSwipeBack` now fails if any case doesn't go back.
- A playlist downloaded as files (Share › Download as M4A/MP3) becomes a local playlist: its
  name, description, cover (`cover.jpg` beside the songs) and order; downloading it again updates
  the same one (`Playlists::from_download`, keyed by the Spotify URI; undoable). Its menu's Add to
  Apple Music fills in the playlist. Saved songs also carry their disc number now. Desktop too
  (name and order).
- "File missing" for every song of a downloaded playlist on the iPhone: the playlist kept
  `/var/mobile/…/Documents/…` while Local Files scanned the same folder as `/private/var/…`
  (an earlier import had added it in that spelling), and Local Files' settings still held the
  Documents folders of three earlier installs (iOS moves the app's container on each install).
  Paths inside the app's Documents are now rebased to this run's folder, in one spelling, at
  launch (`paths::relocate`: Local Files' folders, the save folder, local playlists via
  `Playlists::map_paths`; imported files as they come). Seen on the device's own files.
- Add to Apple Music put Apple Music's copy of a song in the playlist instead of the file: any
  library song with the same title, artist and album counted as "already there". Only songs Glass
  (or ByeTunes, or a sync) put in the music folder count now: Apple Music's (no file, a real store
  ID, or a subscription song; Glass's own carry placeholder IDs from 9 000 000 000) don't, so the
  file goes in beside it, and in a playlist the file takes the copy's place, in order.
- Adding a folder from Files: a folder in another app's space (On My iPhone › that app) was taken
  for an earlier install's Documents by that rebase and folded into Glass's own, so its songs never
  showed; folders in iCloud Drive showed none of the songs that weren't downloaded yet (iCloud
  keeps them in the cloud until opened). Picked folders are now opened before the core starts
  (`PickedFolders`: bookmark plus last path, so a folder that moved takes its playlists' songs
  along) and handed over in `CoreConfig.picked_folders`; only paths outside them are rebased, once,
  at launch. Songs not on the iPhone yet are downloaded (`CloudSongs`, "Downloading N songs to this
  iPhone…" in Local Files) and the scan skips them until they're here (`SF_DATALESS`). Removing a
  folder in Settings forgets it (it came back at the next launch); a folder whose bookmark is lost
  stops being a source, and a lost save folder goes back to Glass's own. "Add a folder" and "import
  songs" share one Files picker. Sources read as Files names them ("iCloud Drive › Music", "On My
  iPhone"). `LocalFoldersUITests` picks a folder through the real Files picker. Core 229 pass
  (new `picked_folders_keep_their_place`); the full UI suite (19 tests) passes; desktop
  `cargo check` clean. iCloud and another app's folder need the device (VALIDATION item 9).
- A Spotify Free account closed Glass about 20 s after every launch (Mac, and the iPhone the
  same way), so it couldn't even be logged out: librespot-core's `check_catalogue` calls
  `exit(1)` for any account that isn't Premium, from both of Glass's sessions (data and
  playback). The vendored librespot-core logs it instead (`vendor/librespot-core/GLASS.md`).
  The playback engine now starts once `/me` says the account is Premium (`account_known`; if
  `/me` fails it starts as before and is let go if the account turns out free). A free
  account browses, plays Local Files and saves songs (Share ▸ Download as); Spotify songs,
  radio and offline downloads say they need Premium instead of waiting for a player Spotify
  won't stream to. Desktop Log out also deletes librespot's `credentials.json`. Seen on the
  user's own free-account session (copied to a scratch HOME): beta.22 exited at ~20 s, the
  fixed build kept running and answered Play with the Premium note. Tests: desktop
  `a_free_account_browses_and_hears_why_spotify_songs_dont_play` (268 desktop tests pass),
  iOS `PolishUITests.testFreeAccountBrowses` (`-demoFree`).
- Sharing between devices didn't work, for three reasons, all fixed and checked over the
  network (the simulator against the desktop app, both directions, `scripts/live-share.sh`):
  the released Mac app (1.0.0-beta.22, protocol 3, pairing codes) and the iPhone (protocol 4)
  ignore each other, and nothing said so: a Glass of the account that speaks another protocol
  is now listed with which one needs updating (protocol 3's tag is keyed with the username,
  so it's recognised). The iPhone resolved a device only on the network interface it was
  first seen on; when that was one its addresses never come from (on this Mac, a virtual
  interface listed before Wi-Fi once the record was cached), it was never listed: it's now
  resolved on any interface, and losing it on one interface no longer drops it. And a Glass
  that quit without a goodbye (killed, crashed, asleep) stayed listed under the same name as
  the live one for up to 75 minutes: devices are now listed only once they take a
  connection, and checked again every 30 s. Also: the Mac can browse another device's songs
  and get the ones picked (Local Files ▸ the device, `Route::Device`), the iPhone says when
  nothing's found yet or local-network access is refused (`Found::Denied`), and addresses
  are tried network first, loopback last. New demo hooks: iOS `-demoShare` and desktop
  `GLASS_DEMO_SHARE=<folder>` run real sharing as the demo account (only demos have it).
  Tests: desktop 272 pass (`only_devices_that_answer_are_listed`, versions, browsing, the
  device page), core 233 pass, `SharingLiveUITests` + `share::tests::live_demo_computer`
  pass twice in a row.
- Tests: core 224 pass (new `errors`, `share` list/get and account tests); desktop
  `cargo check --all-targets` clean; UI tests `PolishUITests` (playlist pane, swipe right,
  browse a device and get songs) and the rest of the suite.

## 2026-12-30 (later): pausing when locked, "can't connect" until Glass was killed

From a report by the owner of a phone, Glass's own logs (Mac and simulator), and a
signed-in simulator. Both apps share the causes and the fixes unless it says iPhone.

- **Nothing connected after a while away, until Glass was killed.** The hour an access
  token is good for was timed with `Instant`, which stands still while the device sleeps:
  Glass went on using an expired one, and Spotify answered "Bad credentials" to
  everything (251 times in one night). `auth::Held` goes by the wall clock too, and a
  token Spotify refuses is replaced and the connection tried once more (`Auth::connect`).
- **Connections that died in the background** went unnoticed, and the next try could be
  two minutes off. `recover::Pulse` notices a suspension; after a minute or more
  everything connects again at once (`woke`), as it does on coming to the front and
  when the network changes (iPhone: `NetworkWatch`). Signing in with the saved session
  is tried for as long as Glass runs.
- **A song played from a list** (search, a single song, an artist's songs) has the
  placeholder `spotify:web-api` for a context. Asking Spotify for it gets 400, so such a
  song never carried on after a reconnect (shown playing, silent), and nothing followed
  the list's last song, autoplay or not. The list itself is played again now
  (`recover::resume_body`, `Playback::list`), and autoplay goes by the last song
  (`ResolveContext::resolve_uri`). A playlist that can't be opened again ends as its
  song alone (`recover::simpler`).
- **Pauses nobody asked for:** Connect losing track of this device was taken for another
  one taking over; an empty state from Spotify made Glass count as not playing, and
  iPhone's audio session was let go 35 s later; the lock screen's controls went away
  while the player was replaced. While something is to play and doesn't sound yet, iOS is
  asked for background time (`waiting_to_sound`).
- The log says what starts and stops the music: the app ("told by the app"), or another
  Spotify app on the account ("told by Spotify", with the start of its device ID).
- Album colors apply to the whole app by default (they kept to Now Playing and the player
  bar). On the desktop, settings from before change over once (`SETTINGS_VERSION` 3); on
  iPhone a choice made in the theme panel is kept.
- Tried on the signed-in simulator (iOS 27.2): stopped for 95 s with a refused token,
  then opened and Play pressed: playing after 3 s; the same in the middle of a song: it
  carries on by itself after 4 s; the same from the lock screen's Play. Locked: a song
  ending, a network change, five quick skips, pause and play. A lone song is followed by
  similar ones. **Not tried:** a real iPhone left locked overnight, and a real change
  from Wi-Fi to cellular (the simulator was told of one).
- For such runs (debug builds): `GLASS_DO=<file>` takes orders from a script
  (`bridge::take_orders`), `GLASS_STALE_TOKEN=<file>` spoils the access token once the
  file is there.

## 2026-12-30: the first TestFlight upload

- `ios/scripts/testflight.sh` archives, signs for distribution and uploads (BUILD.md ▸
  TestFlight): the version goes up as numbers only (1.0.0, the project's build number),
  the bundle ID and team come from `GLASS_BUNDLE` and `GLASS_TEAM`, debug symbols stay
  here unless asked for, `--internal` makes a build for internal testers only.
- `Glass/Resources/PrivacyInfo.xcprivacy`, which App Store Connect asks of every upload:
  no tracking, nothing collected, and the reasons for the two kinds of call Apple lists
  that the app makes (checked against the Release binary's imports: `UserDefaults`, and
  `stat` and its relatives; no boot time, disk space or keyboard calls. The widgets make
  none).
- Checked for what an upload is turned down for: no private API or selector in the
  Swift code; the only permission asked for is the local network, which has its sentence;
  a 1024-pixel icon without transparency; a launch screen; all four orientations on
  iPad; built with Xcode 27.2 for iOS 17 and later; no in-app updater on iPhone.
- `ITSAppUsesNonExemptEncryption` is no longer set in `project.yml`: Glass carries
  encryption code of its own, and the export question is answered in App Store Connect
  for each build.
- An unsigned archive with the script's settings builds: 1.0.0 (4) in the app and its
  widgets, arm64, the privacy manifest inside.
- Signed for the App Store by a paid team, as `app.glass.player.ios` (its widgets
  `.widgets`, its group `group.app.glass.player.ios`): `testflight.sh --keep --internal`
  gives `build/testflight/Glass.ipa`, 1.0.0 (4), Apple Distribution, store profiles
  without devices, `get-task-allow` off, the app group in both, the signature verifies,
  none of this Mac's paths in the binary. Two things on the way: the team showed as a
  free Personal Team in Xcode until its account was signed in afresh, and the app group
  had to be registered on Apple's site by hand (BUILD.md says how; the script now says
  so too). `app.glass.ios` itself is another team's, so TestFlight has its own bundle
  ID, and a TestFlight copy sits beside a sideloaded one on the phone.
- Uploaded: 1.0.0 (4), for internal testers only, to the app record "Glass: Music
  Player" (`testflight.sh --reuse --internal`). Apple took it without a warning: the
  upload shows as Complete, and so the CarPlay scene without its entitlement is no
  obstacle to an upload. With the export question answered in App Store Connect the
  build went to "Ready to Test", and in the internal group "Glass Testers" (which gets
  every later upload by itself) to "Testing".
- **Not checked:** the TestFlight build running on an iPhone. It is the same code as
  the sideloaded beta.25 under another bundle ID and Apple's signing, and nothing in
  the code names the bundle ID where it matters (the Keychain entry and the sign-in
  link keep their names; the app group follows the bundle ID), but nobody has opened
  it yet.
- The listing calls Glass a music player that supports Spotify, not a Spotify app
  (BUILD.md has the words).
- For external testers Apple reviews the build; BUILD.md says what in Glass that review
  is likely to object to. Internal testers need no review.

## 2026-12-18: "no song plays, says song is unavailable" on other people's accounts

- The log from an affected iPhone (beta.25; US Premium account): Spotify answered every
  request for a song's key with a refusal (`error audio key 0 1`, 37 of 37), so nothing
  could be decrypted; the player called each song unavailable and Connect went on to the
  next, a song every 1 to 4 seconds through the queue. The same happens in every app built
  on librespot (its issue 1649): Spotify is ending this way of playing, account by account,
  has said so, and doesn't let an account back in. An account that still gets keys can be
  refused them for a while after asking for many at once, which that skipping did.
- The player now reports a refused key as that (`LoadError::Refused`,
  `PlayerEvent::Refused`, `EngineEvent::Refused`; `vendor/librespot-playback/GLASS.md`):
  at once, without fetching and searching the file, without skipping, marking songs
  unavailable or deleting a downloaded song's file; an account that has been given keys
  waits and asks again first.
- Both apps (`recover::Keys`, `key_refused`): a passing refusal pauses and says "Spotify
  isn't letting this iPhone play right now". An account that gets no keys plays on another
  of its devices from then on, with Glass as the remote (`elsewhere`, `play_elsewhere`,
  `recover::other_device`): the engine is let go, the song carries on on the Spotify app
  when it's listed (a phone or tablet here, a computer on the desktop; never a speaker
  nobody picked), a device picked in Devices is used from then on, and with none around
  the song waits two minutes while a notice offers *Open Spotify* (`CoreEvent::PlaysElsewhere`,
  `ElsewhereNotice`). A Spotify app iOS has put to sleep is still listed, and may take a
  Play and do nothing: every Play sent to another device in this mode is watched
  (`recover::Sent`, 8 s) until Spotify shows that device playing; one that doesn't start
  is left out, the notice comes back, and it's asked again when Glass returns to the
  front or Play is pressed. The notice closes by itself once a device takes the song,
  and "nowhere to play" is only said once the list of devices is a current one (it's
  asked for once a minute otherwise, so the Spotify app may be there unseen).
- Which device is taken without asking (`recover::other_device`, `recover::Here`): the
  one that's active already; else, among devices of this device's kind that can play and
  aren't another player like Glass (`like_glass`: it's refused keys there too; such
  players report no brand, which `sp::player::device_json` now passes on with the model,
  software, `can_play` and `is_offline`), the only phone or tablet on an iPhone, and on a
  computer the one that goes by this computer's name (the Spotify app next to Glass does).
  Never a guess between several, or somebody else's PC. A device picked in Devices is kept
  for next time when it's of this device's kind (`Settings::elsewhere_device`).
- An account whose songs have played in Glass (`Settings::had_keys`) isn't written off
  for one refusal right after launch: that's a passing one first, and only the third in
  a row makes it an account that plays elsewhere (and forgets `had_keys`, so the next
  launch knows at once).
- The log no longer fills with the decoder's notes (20,000 lines in five minutes there).
- Tests: desktop `ui/tests.rs` (a key held back, an account given none, no other device,
  a device picked in Devices, a song that waited too long for one, a device that takes a
  Play and stays silent) and `recover`;
  `PolishUITests.testAccountThatPlaysElsewhereIsTold`. `live_refused_key` (opt-in)
  rehearses a refusal against Spotify on an account that gets its keys: in a debug build,
  keys count as refused while the file named by `GLASS_REFUSE_KEYS` exists (the desktop
  with `cargo run`, the simulator with `SIMCTL_CHILD_GLASS_REFUSE_KEYS`).
- The iPhone core's own flow (the device asleep, coming back to the front) has no test
  of its own: it's the desktop's logic, which has, plus those two steps.
- Rehearsed against Spotify on 2026-12-19, on an account that gets its keys, with the
  debug switch: `live_refused_key` (refused at once with nothing skipped, plays with its
  key, held back: asked again, then said after 11 s); `live_play_elsewhere` (the Spotify
  app on this Mac is the device picked; a Play sent to it while nothing was active showed
  as playing 1.1 s later; pause and play from here; once it has quit it's no longer
  listed). In the iPhone app on a simulator (no Spotify app there): the notice, *Open
  Spotify* saying it isn't installed, the Mac picked in Devices taking the waiting song,
  play, skip and pause from Glass, and after Spotify quit and came back the song carrying
  on by itself from where it was while the notice closed. That run found one fault, now
  fixed: *Open Spotify* without Spotify installed gave the waiting song up, so the device
  picked next didn't start it.
- Built-in GraphQL hashes updated to Spotify.app 1.3.13's (`searchDesktop`, `browsePage`):
  Spotify updated itself on the Mac used for that rehearsal, and the test that compares
  them with the installed app failed in both suites. Checked read-only first
  (`live_routes`): all 35 routes answer the same with the old hashes and the new.
- **Not checked on an account Spotify has cut off**, and not with the Spotify app on the
  same iPhone (a simulator has none): that a song really starts there, and how Spotify
  answers a Play sent to an app that's asleep. The desktop app's own window wasn't
  driven in that rehearsal either: its parts were (the two live tests and `ui/tests.rs`).
  VALIDATION.md 22.

## 2026-12-16: the car without Apple's entitlement, iPhone Duo, lyrics into the visualizer

- The lyrics fade and blur into the visualizer on iOS and the desktop instead of stopping
  at a hard edge (`LyricsPane`, `src/ui/nowplaying.rs`).
- The car on an ordinary iPhone: lyrics as the Now Playing picture, a Live Activity and
  widgets (`CarDisplays`, `CarCard`, `GlassWidgets/`), kept up to date while the phone is
  locked. Glass as a CarPlay audio app (`CarApp`) is written for an install that has
  Apple's entitlement; free accounts can't get it. Details: BUILD.md ▸ CarPlay.
- iPhone Duo layouts for every way of holding it (ARCHITECTURE.md ▸ Layouts). With them,
  for every device: no more `UIScreen.main`; the assistant's column is Glass's own (the
  system's inspector opened by itself on the Duo); narrow wide bars drop the volume so the
  song's title fits; "visuals" is lit only while the visualizer is on screen; names and
  counts under a page's title share a line.
- Fixed a freeze that beta.24 has too: scrolling a page (Home, a playlist, an artist) could
  lock the app up (iOS 26; not seen on 27.2; 17 and 18 untried). Pages were a `LazyVStack`
  of a few very different blocks. It guesses its height from their average (2256, 1896,
  1664, then 1487 pt for one playlist), and while it was guessing, anything redrawn in it
  could set it laying itself out without end: the playing song's bars and the titles'
  blinking cursor most often. Pages and search are a plain `VStack` now (shelves and grids
  in them are lazy themselves), and Core Animation moves the bars and the cursor, so
  nothing in a list redraws on a timer. `testListsKeepScrolling` watches for it.
- Pages no longer run past the screen's edge when the action row is too wide for it (an
  artist's: play, shuffle, Following): shuffle drops its name there. The song's row in Now
  Playing can be pulled down to close it, as the rest of the top could; on a folded Duo
  that row is all there is. Sheets keep clear of the Duo's clock when the keyboard lifts them.
- The cover and controls only: tap the cover, or the lit lyrics/queue/… button, on every
  device. (On wide screens tapping the cover used to open the album; it's in the ⋯ menu.)
- iPhone Duo: Now Playing can be arranged by hand, piece by piece, for each way of holding
  the phone (ARCHITECTURE.md ▸ Layouts). The side buttons no longer run under the camera's
  hole with the folded phone on its side.

## 2026-12-31: Rustify playback on iPhone, and 1.0.0-beta.25

- Playback on iPhone now runs on the vendored Rustify stack: PlayPlay key derivation and
  streams (`rustify-core`), decoding and output (`rustify-audio`; Symphonia plus CoreAudio's
  AVAudioSession/RemoteIO), queue/transport (`rustify-player`) and a same-account Spotify
  Connect receiver. `librespot-playback`, `librespot-connect` and `rodio` are no longer
  linked; `librespot-core/audio/metadata/protocol/oauth` remain for the shared data
  services, OAuth and downloads, as on the Mac.
- The engine keeps the fast-first-track path: the tapped song starts from one metadata
  lookup while the full context loads behind it (`AdoptContext`), with a 10-minute context
  cache; playlist/library paging runs concurrently.
- Local files and the DJ's voice clips now play through Rustify's audio output; the
  six-band EQ, mono downmix and the visualizer run on Rustify's output for Spotify songs.
  A refused PlayPlay key is retried after 3 s and 7 s on an account that has had keys;
  a never-granted account is reported at once, without skipping the queue, so the existing
  "play on another device" fallback works. The refusal behaviour was verified with a
  forced refusal in a debug build, not on a no-key account.
- Verified on the iPhone: engine ready 1–2 s after launch, the first track of Liked Songs
  (1,667 tracks) playing in under a second with the context adopted behind it, and a
  second track from the same context instant; `cargo test` 306 passed, 19 ignored;
  Release 1.0.0-beta.25 (6) uploaded to internal TestFlight. The public beta.25 IPA is
  built ad hoc with `ios/scripts/package-ipa.sh`; the complete source is in
  glass-releases/source-ios.
- Still not wired: the DJ's spoken narration, gapless (the setting is ignored), and the
  Downloads page still writes the older librespot cache, which the Rustify player does
  not consume.

## Not done / needs you

- Everything in VALIDATION.md "Needs a real iPhone" (no device attached here).
- Real Spotify writes (reorder, save to Spotify, likes by the assistant) and the real
  ChatGPT/OpenAI flows weren't run against your accounts.
- A signed archive: signing needs your team; nothing about signing is stored.
- Distribution: 1.0.0-beta.25 is published as an ad hoc .ipa (prerelease `ios-v1.0.0-beta.25`
  on glass-releases, not marked latest so the Mac updater's feed is untouched), with its
  complete source in glass-releases/source-ios (LAME is linked statically; the source meets
  the LGPL's relinking requirement). The provider constraints in ARCHITECTURE.md still apply.

## Build notes

- Disk on the dev Mac is tight (a few GB free). `ios/core` builds with `incremental = false`
  and line-tables debug info. Desktop checks use a separate target dir that's deleted after.
- `xcodegen` must run after adding Swift files (Glass.xcodeproj lists files explicitly).
- Simulator: "Glass iPhone 17 Pro" (`ios/build/sim-id`). Launch flags: `-demo`,
  `-route playlist|artist|album|home|search|liked|local|settings|nowplaying`,
  `-pane lyrics|queue|playlist|devices`, `-lyrics word|lrclib-word|cjk|line|plain|instrumental|none|ambiguous`
  (`word`: LRCLIB's lines upgraded to a sample lrc.red word sync with a duet and backing vocals),
  `-demoAt <ms>` and `-demoPaused` (where the demo song is),
  `-viz`, `-autoSignIn`, `-ephemeralSignIn`, `-demoFree` (the demo account is Spotify Free),
  `-demoShare` (sharing runs for real as the demo account, with the desktop's `GLASS_DEMO_SHARE`),
  `-demoFolders fresh|kept` (the demo's Local Files
  reads real folders and opens picked ones; `fresh` forgets them first); debug builds only: `-probeSpotify <credentials.json>
  [-probeEngine] [-probePlay]`, `-probeSave [-mp3]`, `-probeBonjour`, `-probeHashes`,
  `-assistantMock <base URL>` (the assistant against scripts/mock-openai.py), `-probeTranslate`
  (what the Translation framework offers here, to Documents/probe.log), `-mockTranslate`
  (a stand-in translator for UI tests).
