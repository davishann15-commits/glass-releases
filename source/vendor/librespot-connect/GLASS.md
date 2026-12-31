# librespot-connect 0.8.0, patched for Glass

This is librespot-connect 0.8.0 from crates.io (MIT licensed, © the
librespot contributors, https://github.com/librespot-org/librespot) with
support for Spotify's DJ. `Cargo.toml` in the app uses it via
`[patch.crates-io]`; everything else is unchanged.

Why: resolving the DJ (`spotify:playlist:37i9dQZF1EYkqdzj48dyYq`) through
`context-resolve` returns no songs, only metadata with a
`lexicon_context_url`
(`hm://lexicon-session-provider/context-resolve/v2/session?contextUri=…`).
That session returns the mix a page at a time:
songs, each page linking the next with `next_page_url`, and the DJ's lines
as `narration.intro.*` / `narration.outro.*` metadata on songs. Upstream
plays the empty context (nothing happens) and only follows `page_url`.

Changes (all marked `Glass` in the source):

- `src/lib.rs` — `glass` (the hook below) is public.

- `src/context_resolver.rs` — a context that resolves to no songs but has a
  `lexicon_context_url` is fetched from that session instead; an `hm://`
  address resolves directly (the next page). Later pages come back as a
  single page, which is wrapped into a context. `ResolveContext::append_context`
  is `pub(crate)` so `spirc.rs` can ask for the next page.
- `src/state/context.rs` — a context remembers its `next_page_url`;
  `ConnectState::next_page_url()`.
- `src/spirc.rs` — near the end of a context that has a next page, the next
  page is appended instead of starting autoplay; `load_track` calls the
  hook below and may load the song paused.
- `src/glass.rs` (new) — `set_track_hook`: the app hears about each song
  as it loads (with its metadata and the next song's, and whether it's to
  play or was loaded paused), and can hold a playing one's start (Glass lets
  the DJ speak first). The hook can be set again (each new player sets its
  own, so a reconnect never leaves an older one in place). `TrackStart` also
  says whether the song before played to its end (`after_end`, set around
  `handle_next` for `EndOfTrack` in `src/spirc.rs`): a skip from another app
  shouldn't get the DJ's closing line for the song skipped.
- `src/state.rs` — the device reports `supports_dj`, so other Spotify apps
  can start the DJ on Glass.
- `src/spirc.rs` — when the main loop ends on its own (the session or a
  dealer stream died), `SessionDisconnected` goes to the player at once, and
  the player is paused. Upstream sent the event only from
  `handle_disconnect`, after two requests to Spotify that fail when the
  network is what went away, so the app never heard and kept sending commands
  to the closed task ("Internal error { channel closed }"). `Shutdown` ends
  the loop even when telling Spotify fails.
- `src/spirc.rs` — staying alive and answering:
  - The loop ends the moment the session does
    (`Session::glass_invalidated`, in Glass's librespot-core). Upstream only
    looks at `is_invalid` when the loop's next event comes. With a song
    playing that's when the next one is about to load: a connection Spotify
    closed mid-song (it closes them every few hours) stopped the music up to
    a song later, at whatever came next.
  - `SessionDisconnected` now only means that: the loop ended.
    `handle_disconnect` no longer sends it, since it also runs when playback
    moves to another device, which the app took for a dead engine (and
    started a new one).
  - The requests the loop waits on have time limits (`STATE_TIMEOUT`,
    `SETUP_TIMEOUT`, `CONTEXT_TIMEOUT`): sending this device's state,
    registering on a new dealer connection, reading a context for a load.
    The loop handles nothing else while it waits (no play, pause or skip, no
    next song), and upstream waits for as long as the request takes to fail.
  - When another device takes over, the sound stops first and the player
    stops whether or not Spotify could be told (upstream returned early when
    that failed, and kept playing).
  - A command that fails is logged as a warning (a Play that fails here plays
    nothing).
  - `PlayerEvent::Failed` (Glass's librespot-playback: a song that couldn't
    be fetched for now) is left alone: nothing is marked unavailable and
    nothing is skipped. The app reconnects and carries on.
- `src/spirc.rs` — a dealer connection that drops and comes back no longer stops or
  disturbs the song (phones drop it often; the audio doesn't use it):
  - No device being active isn't another device taking over (`Standing`). Upstream
    compared the active device's id with its own, so Spotify saying "none", which it
    does when it loses track of a device whose connection dropped, paused and stopped
    the music. Glass tells Spotify again that this device plays (`glass_insist`).
  - Registering on the new connection while a song plays doesn't load what Spotify last
    knew this device to be playing over it.
  - If registering fails there, it's tried again (`REGISTER_AGAIN`, up to
    `REGISTER_TRIES`) instead of ending the loop, and with it the song.
- `src/spirc.rs`, `src/state/tracks.rs`, `src/glass.rs` — the queue:
  `set_queue_hook` hears what's next with each state update (URIs, and which
  the user queued; with `Spirc::glass_id` to tell devices apart), and
  `Spirc::glass_move_next` moves a song listed next (queued songs stay ahead
  of the rest; a context song moved in among them becomes queued).
- `Cargo.toml` — `http` and `protobuf-json-mapping`.

The DJ's voice itself is in the app (`src/dj.rs`): each line's SSML is
spoken by Spotify's text-to-speech service (`/client-tts/v1/fulfill`, the
`ResolveRequest` from tts-resolve.proto), as public projects documented.

Test (plays the DJ at volume 0 on a test device):
`cargo test --release live_dj -- --ignored --nocapture` in the app.
- `src/context_resolver.rs` — autoplay after a plain list of songs is asked for with the
  song it ends with. Upstream asked with the list's placeholder (`spotify:web-api`),
  which Spotify answers with 400, so the music stopped at the list's end.
- `src/spirc.rs` — what starts and stops the music is logged: the app's Play, Pause and
  Disconnect, and Pause, Resume and Transfer from another Spotify app.
