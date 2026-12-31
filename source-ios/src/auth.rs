//! Sign-in. Glass uses Spotify's normal OAuth (PKCE) page in your browser.
//! The refresh token is stored in `session.json`; librespot keeps its own
//! reusable login in `credentials.json` (see `engine`). Both are readable only
//! by you, in a folder only you can open. Access tokens stay in memory and are
//! refreshed about an hour later.

use crate::config::config_dir;
use anyhow::{Context, Result, anyhow};
use librespot_oauth::{OAuthClient, OAuthClientBuilder, OAuthToken};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub const REDIRECT_URI: &str = "http://127.0.0.1:8898/login";

/// Every permission Glass asks for, and why.
pub const SCOPES: &[&str] = &[
    "streaming",                   // play audio on this computer
    "user-read-playback-state",    // see what's playing and on which device
    "user-modify-playback-state",  // play, pause, skip, queue, transfer
    "user-read-currently-playing", // now-playing bar
    "user-read-recently-played",   // Recents and Home
    "user-read-playback-position", // resume podcasts
    "user-top-read",               // Home and Profile
    "user-library-read",           // Your Library
    "user-library-modify",         // like, save, remove
    "user-follow-read",            // followed artists
    "user-follow-modify",          // follow and unfollow
    "playlist-read-private",       // your playlists
    "playlist-read-collaborative", // collaborative playlists
    "playlist-modify-private",     // edit your playlists
    "playlist-modify-public",      // edit your public playlists
    "ugc-image-upload",            // playlist cover images
    "user-read-private",           // country, product (Premium) and explicit filter
    "user-read-email",             // asked for as Spotify's own apps do; Glass doesn't show it
];

const DONE_PAGE: &str = "<html><body style=\"font-family:-apple-system;background:#111;color:#eee;\
display:flex;align-items:center;justify-content:center;height:100vh\"><div>\
<h2>Signed in to Glass</h2><p>You can close this tab.</p></div></body></html>";

#[derive(Serialize, Deserialize)]
struct Stored {
    refresh_token: String,
}

fn session_path() -> PathBuf {
    config_dir().join("session.json")
}

fn client(client_id: &str) -> Result<OAuthClient> {
    OAuthClientBuilder::new(client_id, REDIRECT_URI, SCOPES.to_vec()).open_in_browser().with_custom_message(DONE_PAGE).build().map_err(|e| anyhow!("{e}"))
}

/// Unblocks a sign-in that is still waiting for the browser, so the redirect
/// port is free for the next attempt.
pub fn cancel_sign_in() {
    use std::io::Write;
    let host = REDIRECT_URI.trim_start_matches("http://").split('/').next().unwrap_or_default();
    let Ok(addr) = host.parse() else { return };
    if let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        let _ = s.write_all(b"GET /login?error=cancelled HTTP/1.1\r\n\r\n");
    }
}

#[cfg(not(glass_mobile))]
pub fn has_saved_session() -> bool {
    session_path().exists()
}

#[cfg(not(glass_mobile))]
pub fn forget_session() {
    let _ = std::fs::remove_file(session_path());
    // The playback engine's reusable login (librespot's), for the same account.
    let _ = std::fs::remove_file(crate::config::config_dir().join("credentials.json"));
}

/// Writes the session, readable only by this user.
#[cfg(not(glass_mobile))]
fn save_refresh(token: &str) -> Result<()> {
    crate::config::write_private(&session_path(), serde_json::to_string(&Stored { refresh_token: token.into() })?.as_bytes())?;
    Ok(())
}

#[cfg(not(glass_mobile))]
fn load_refresh() -> Option<String> {
    let s = std::fs::read_to_string(session_path()).ok()?;
    serde_json::from_str::<Stored>(&s).ok().map(|s| s.refresh_token)
}

// iOS (ios/core): the refresh token lives in the Keychain, not in a file.
#[cfg(glass_mobile)]
const KEYCHAIN_KEY: &str = "spotify-refresh-token";

#[cfg(glass_mobile)]
pub fn has_saved_session() -> bool {
    load_refresh().is_some()
}

#[cfg(glass_mobile)]
pub fn forget_session() {
    let _ = crate::platform::secrets().delete(KEYCHAIN_KEY);
}

#[cfg(glass_mobile)]
fn save_refresh(token: &str) -> Result<()> {
    crate::platform::secrets().set(KEYCHAIN_KEY, token).map_err(|e| anyhow!("{e}"))
}

#[cfg(glass_mobile)]
fn load_refresh() -> Option<String> {
    crate::platform::secrets().get(KEYCHAIN_KEY).ok().flatten().filter(|t| !t.is_empty())
}

/// How long before it runs out a token is replaced.
const EARLY: Duration = Duration::from_secs(60);
/// How long asking Spotify for a new token may take.
const REFRESH_WITHIN: Duration = Duration::from_secs(20);

/// The access token in use, and until when Spotify takes it.
///
/// Told by the clock on the wall. librespot's `expires_at` is an `Instant`, which on
/// Apple's systems (and Linux) stands still while the device sleeps: after a night in
/// a pocket an hour-old token had, by that clock, most of its hour left. Glass kept
/// signing in with it, Spotify answered "Bad credentials" to every try, and nothing
/// but restarting the app (or as long awake as the token had left) ended it.
struct Held {
    token: OAuthToken,
    got: SystemTime,
    until: SystemTime,
}

impl Held {
    fn new(token: OAuthToken) -> Self {
        let got = SystemTime::now();
        let until = got + token.expires_at.saturating_duration_since(Instant::now());
        Self { token, got, until }
    }

    /// Whether it's still good at `now`. (Neither clock alone: the wall's can be set
    /// back, and then a token got "later" than now isn't trusted either.)
    fn good(&self, now: SystemTime) -> bool {
        now + EARLY < self.until && now + EARLY >= self.got && self.token.expires_at > Instant::now() + EARLY
    }
}

/// Whether `e` is Spotify's login turning the access token down, rather than the
/// network or anything else going wrong.
fn token_refused(e: &anyhow::Error) -> bool {
    let e = format!("{e:#}");
    e.contains("Bad credentials") || e.contains("Could not validate credentials")
}

/// Holds the current access token and refreshes it when it expires.
pub struct Auth {
    client_id: String,
    held: Arc<Mutex<Held>>,
}

impl Auth {
    fn holding(client_id: &str, token: OAuthToken) -> Self {
        Self { client_id: client_id.into(), held: Arc::new(Mutex::new(Held::new(token))) }
    }

    /// Opens the browser for sign-in. Blocks until the redirect arrives.
    pub async fn sign_in(client_id: &str) -> Result<Self> {
        let id = client_id.to_string();
        let token = tokio::task::spawn_blocking(move || client(&id)?.get_access_token().map_err(|e| anyhow!("{e}"))).await??;
        save_refresh(&token.refresh_token)?;
        Ok(Self::holding(client_id, token))
    }

    /// A sign-in finished elsewhere (iOS: the system's web sign-in sheet, see
    /// ios/core/src/signin.rs). Keeps its refresh token like `sign_in` does.
    #[cfg(glass_mobile)]
    pub fn from_token(client_id: &str, token: OAuthToken) -> Result<Self> {
        save_refresh(&token.refresh_token)?;
        Ok(Self::holding(client_id, token))
    }

    /// Uses the saved refresh token from a previous run.
    pub async fn resume(client_id: &str) -> Result<Self> {
        let refresh = load_refresh().context("no saved session")?;
        let id = client_id.to_string();
        // (On a task of its own: see `bearer`.)
        let token = tokio::spawn(async move {
            let token = renew(&id, &refresh).await?;
            keep_refresh(&token);
            anyhow::Ok(token)
        })
        .await??;
        Ok(Self::holding(client_id, token))
    }

    /// A valid bearer token, refreshing first if it expires within a minute.
    pub async fn bearer(&self) -> Result<String> {
        let mut held = self.held.clone().lock_owned().await;
        // For trying out a token that Spotify has let go of and the clock says is good
        // (debug builds only): once the file named by GLASS_STALE_TOKEN is there.
        #[cfg(debug_assertions)]
        if let Some(flag) = std::env::var_os("GLASS_STALE_TOKEN").filter(|f| std::path::Path::new(f).exists()) {
            log::warn!("GLASS_STALE_TOKEN: the access token is a stale one from here on");
            let _ = std::fs::remove_file(flag);
            held.token.access_token = "stale".into();
            held.got -= Duration::from_secs(600);
        }
        if held.good(SystemTime::now()) {
            return Ok(held.token.access_token.clone());
        }
        // On a task of its own, so it's finished even if whoever asked gives up
        // waiting: Spotify may answer with a new refresh token, and end the old one.
        let id = self.client_id.clone();
        tokio::spawn(async move {
            let used = held.token.refresh_token.clone();
            let fresh = match renew(&id, &used).await {
                Ok(t) => t,
                // Another Glass on this computer (another build taking over) may
                // have refreshed since and been given a new token: the saved one.
                Err(e) => match load_refresh().filter(|saved| *saved != used) {
                    Some(saved) => renew(&id, &saved).await?,
                    None => return Err(e),
                },
            };
            keep_refresh(&fresh);
            *held = Held::new(fresh);
            Ok(held.token.access_token.clone())
        })
        .await?
    }

    /// Spotify turned `token` down: the next `bearer` gets a new one. False when there's
    /// no point: it's a new one already, so the token isn't what's wrong.
    async fn refused(&self, token: &str) -> bool {
        let mut held = self.held.lock().await;
        if held.token.access_token != token {
            return true;
        }
        if held.got.elapsed().is_ok_and(|age| age < EARLY) {
            return false;
        }
        held.until = UNIX_EPOCH;
        true
    }

    /// Signs in to one of Spotify's services: `connect` with an access token, and once
    /// more with a new one if Spotify turns the first down, whatever the clock says
    /// about it (Spotify can end a token early, too).
    pub async fn connect<T, F: Future<Output = Result<T>>>(&self, connect: impl Fn(String) -> F) -> Result<T> {
        let token = self.bearer().await?;
        match connect(token.clone()).await {
            Err(e) if token_refused(&e) && self.refused(&token).await => {
                log::info!("Spotify didn't take the access token; trying with a new one");
                connect(self.bearer().await?).await
            }
            r => r,
        }
    }
}

/// A new access token for `refresh`, which stays the refresh token unless Spotify
/// sends another.
async fn renew(client_id: &str, refresh: &str) -> Result<OAuthToken> {
    let client = client(client_id)?;
    let asked = tokio::time::timeout(REFRESH_WITHIN, client.refresh_token_async(refresh)).await;
    let mut token = asked.map_err(|_| anyhow!("timeout asking Spotify for a new access token"))?.map_err(|e| anyhow!("{e}"))?;
    if token.refresh_token.is_empty() {
        token.refresh_token = refresh.to_string();
    }
    Ok(token)
}

/// Saves the refresh token for the next start. Not being able to is no reason to turn
/// down the access token that came with it.
fn keep_refresh(token: &OAuthToken) {
    if let Err(e) = save_refresh(&token.refresh_token) {
        log::warn!("couldn't save the session: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn token(access: &str, left: u64) -> OAuthToken {
        OAuthToken { access_token: access.into(), refresh_token: "refresh".into(), expires_at: Instant::now() + Duration::from_secs(left), token_type: "Bearer".into(), scopes: Vec::new() }
    }

    /// The bug behind "can't connect until I kill the app": the phone slept through the
    /// token's hour, and the clock it was timed by had stood still.
    #[test]
    fn a_token_runs_out_while_the_device_sleeps() {
        let held = Held::new(token("a", 3600));
        let now = SystemTime::now();
        assert!(held.good(now), "just got");
        assert!(held.good(now + Duration::from_secs(3000)));
        // Eight hours later by the wall's clock; `expires_at` hasn't moved, as in sleep.
        assert!(held.token.expires_at > Instant::now() + Duration::from_secs(3500));
        assert!(!held.good(now + Duration::from_secs(8 * 3600)), "Spotify has let it go");
        assert!(!held.good(now + Duration::from_secs(3550)), "about to run out");
        assert!(!held.good(now - Duration::from_secs(7200)), "the clock was set back: can't tell");
        assert!(!Held::new(token("a", 30)).good(now));
    }

    #[test]
    fn tells_a_refused_token_from_a_bad_network() {
        assert!(token_refused(&anyhow!("Permission denied {{ Login failed with reason: Bad credentials }}").context("couldn't connect to Spotify")));
        assert!(token_refused(&anyhow!("Spotify Connect: Permission denied {{ Login failed with reason: Could not validate credentials }}")));
        assert!(!token_refused(&anyhow!("failed to lookup address information")));
        assert!(!token_refused(&anyhow!("Login failed with reason: Premium account required")));
    }

    /// A token turned down is asked for anew, but not over and over.
    #[tokio::test]
    async fn a_refused_token_is_replaced_once() {
        let auth = Auth::holding("id", token("a", 3600));
        assert!(!auth.refused("a").await, "a new token turned down: the token isn't what's wrong");
        assert_eq!(auth.bearer().await.unwrap(), "a");
        auth.held.lock().await.got -= Duration::from_secs(600);
        assert!(auth.refused("a").await);
        assert!(!auth.held.lock().await.good(SystemTime::now()), "the next one asked for is new");
        assert!(auth.refused("an older one").await, "replaced meanwhile: worth trying with that");
    }

    #[tokio::test]
    async fn connecting_is_tried_again_only_for_the_token() {
        let auth = Auth::holding("id", token("a", 3600));
        let tries = AtomicU32::new(0);
        let r: Result<()> = auth
            .connect(|_| {
                tries.fetch_add(1, Ordering::Relaxed);
                async { Err(anyhow!("no route to host")) }
            })
            .await;
        assert!(r.is_err());
        assert_eq!(tries.load(Ordering::Relaxed), 1);
        assert_eq!(auth.connect(|t| async move { Ok(t) }).await.unwrap(), "a");
    }
}
