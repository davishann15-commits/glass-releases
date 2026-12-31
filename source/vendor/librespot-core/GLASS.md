# librespot-core 0.8.0, patched for Glass

This is librespot-core 0.8.0 from crates.io (MIT licensed, © the librespot
contributors, https://github.com/librespot-org/librespot) with changes to
its HTTP client (idle connections, time limits), a way to wait for a session
to end, one to its handling of free accounts, and one lint attribute.
`Cargo.toml` in the app uses it via `[patch.crates-io]`; everything else is
unchanged.

Why: librespot builds its hyper client without a pool timer, and hyper only
closes idle connections when it has one. Each burst of requests (a page's
metadata, a playlist's songs) opened connections that then stayed open for as
long as the app ran: an idle Glass held over 50 connections to Spotify's API.

Changes (marked `Glass` in the source):

- `src/http_client.rs` — the client gets hyper-util's Tokio timer, closes
  connections idle for 30 s and keeps at most 4 per host.
- `Cargo.toml`, `Cargo.toml.orig` — hyper-util's `tokio` feature, for the timer.
- `src/http_client.rs`, `src/spclient.rs` — time limits. Upstream has none: a
  request on a connection that died without a word (the network changed, the
  computer slept, a phone left Wi-Fi) waited for as long as TCP did, minutes.
  Connect's loop waits on such requests and does nothing else meanwhile, so
  playback stopped at the end of the song and no button did anything.
  - Every connection goes through `glass_tcp`: 10 s to connect, and TCP
    keepalive (15 s idle, 3 probes 5 s apart; on Linux also 30 s for sent data
    to be acknowledged), so a dead connection is closed in about 30 s. This is
    what covers the audio streams, which take their requests from
    `request_stream` without a limit of their own.
  - `request` gives an answer 20 s to start and `request_body` 45 s to finish
    (`HttpClientError::Timeout`, a `DeadlineExceeded`).
  - `SpClient::request_with_options` asks once more after a timeout, not ten
    times (each try waits out the whole limit).
- `src/connection/mod.rs` — the 5 s limit on reaching an access point covers
  connecting as well as the handshake. Upstream's block there isn't `async`, so
  it connected first, without a limit: an access point that didn't answer was
  waited on for over a minute instead of the next one being tried.
- `src/dealer/mod.rs` — a ping has 10 s to be answered (upstream: 3), and a dealer that
  couldn't be reached is tried again after 3 s (upstream: 10).
- `src/session.rs` — `Session::glass_invalidated()`: a future that's done when
  the session is invalid (its connection closed or timed out, or `shutdown`).
  Nothing told a task that was waiting on something else; see
  vendor/librespot-connect/GLASS.md.
- `Cargo.toml` — the tokio dev-dependency (only the "macros" feature, which the
  dependency has anyway) is gone, so the tests below run from the app.
- `src/authentication.rs` — an `#[expect(deprecated)]` that nothing matches with
  the dependency versions Glass builds against is an `#[allow]`, so builds stay
  free of warnings.
- `src/session.rs` — `check_catalogue` logs an account that isn't Premium instead of
  calling `exit(1)`. Upstream ends the whole process the moment a free account's
  product info arrives (its own comment: "TODO: logout instead of exiting"), so Glass
  closed itself about 20 seconds after every launch with a free account saved, before
  it could be signed out. Free accounts browse with Glass; it doesn't start its
  playback engine for them (the app checks the account's product itself).

## iOS (Glass for iOS, `ios/`)

The `sysinfo` crate doesn't build for iOS, and librespot only uses it for the OS
version in its client headers. On iOS (only):

- `src/ios_sys.rs` — new: the kernel and OS versions from `sysctlbyname`
  (`kern.osrelease`, `kern.osproductversion`).
- `src/config.rs` — `OS` is "macos" on iOS (Spotify's access points accept the
  desktop's platform; the client presents as Glass's desktop build) and
  `os_version()`/`kernel_version()` come from `ios_sys`.
- `src/spclient.rs` — reads `crate::config::kernel_version()` instead of calling
  `sysinfo` itself (on other platforms that function is the same `sysinfo` call).
- `src/lib.rs` — `#[cfg(target_os = "ios")] mod ios_sys;`.
- `Cargo.toml`, `Cargo.toml.orig` — `sysinfo` only for non-iOS targets; `libc` for iOS.

Desktop builds behave as before: apart from the `kernel_version()` indirection,
every change is behind `target_os = "ios"`.

Tests: `cargo test -p librespot-core --lib glass` (a request nobody answers ends
with a timeout; waiting for a session's end).
