//! The playback engine, built on Rustify's components.
//!
//! This replaces librespot's `Player` + `Spirc` (and its rodio backend / Glass DSP
//! sink) with the exact stack Rustify uses:
//!
//! - `rustify-core`: the authenticating API client, spclient (audio files,
//!   Client-Token, PlayPlay license, encrypted stream download, on-the-fly
//!   decryption into a growing cache file) and the catalog loaders that turn a
//!   play body into `Track`s.
//! - `rustify-player`: the background player thread, queue model (user queue,
//!   context, autoplay, shuffle, repeat), `PlayerCommand`/`PlayerState`, early
//!   prefetch and `run_active`'s 25 ms transport loop.
//! - `rustify-audio`: `GrowingAudio`, `StreamDecoder` (Symphonia: Ogg Vorbis,
//!   FLAC, MP3, AAC, WAV), the decoder thread with resampling/pitch/tempo, and
//!   the cpal output callback that blends songs and applies EQ, volume and the
//!   limiter.
//!
//! What Glass's app layer sees is unchanged: the same `Engine`, `PlayMode`,
//! `EngineEvent`s and `Controls` (the `spirc`-shaped methods the app calls) so
//! `App` keeps its recovery, lyrics, queue and Now Playing logic.

use crate::config::{Quality, Settings, cache_dir, config_dir};
use crate::dsp::DspParams;
use anyhow::{Result, anyhow};
use rustify_core::catalog::{self, Track};
use rustify_core::{ApiClient, AudioCache, AuthSession, Pathfinder, SpClient};
use rustify_player::{Player, PlayerCommand, RepeatMode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long starting an engine may take. (Rustify's own player starts its download
/// runtime immediately; the data session Glass shares for downloads/DJ signs in here.)
pub const START_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);

pub async fn started_in_time<T>(start: impl Future<Output = Result<T>>) -> Result<T> {
    started_within(START_WITHIN, start).await
}

async fn started_within<T>(limit: std::time::Duration, start: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(limit, start).await.unwrap_or_else(|_| Err(anyhow!("no answer from Spotify in time")))
}

/// The messages Glass's app layer reads (the same shape librespot's engine produced).
#[derive(Debug, Clone)]
pub enum EngineEvent {
    Playing {
        uri: String,
        position_ms: u32,
    },
    Paused {
        position_ms: u32,
    },
    Position {
        position_ms: u32,
    },
    Loading {
        uri: String,
    },
    /// The song about to play, Web-API shaped.
    Track(Value),
    Dj {
        uri: String,
        say: Vec<crate::dj::Line>,
        ready: Vec<crate::dj::Line>,
        hold: bool,
    },
    Stopped,
    EndOfTrack,
    Unavailable,
    Failed {
        uri: String,
        position_ms: u32,
    },
    Refused {
        uri: String,
        position_ms: u32,
        granted: bool,
    },
    Output(String),
    Volume(u16),
    Shuffle(bool),
    Repeat {
        context: bool,
        track: bool,
    },
    SessionLost,
    Upcoming(Vec<(String, bool)>),
}

/// Shuffle and repeat for a new load.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayMode {
    pub shuffle: bool,
    pub repeat: bool,
    pub repeat_track: bool,
}

impl PlayMode {
    pub fn for_load(body: &Value, shuffle: bool, repeat: &str) -> Self {
        let context = body["context_uri"].as_str().unwrap_or("");
        let first = body["uris"][0].as_str().unwrap_or("");
        let in_order = crate::dj::is_dj(context) || context.starts_with("spotify:show:") || first.starts_with("spotify:episode:");
        Self { shuffle: shuffle && !in_order, repeat: repeat != "off", repeat_track: repeat == "track" }
    }
}

/// The `spirc`-shaped surface the app (and assistant) call to control this
/// computer's own player. Each method is idempotent, as `Spirc`'s were.
#[derive(Clone)]
pub struct Controls {
    player: Player,
    api: ApiClient,
    rt: tokio::runtime::Handle,
}

impl Controls {
    pub fn play(&self) -> Result<()> {
        let s = self.player.snapshot();
        if s.paused || (s.playing && !s.paused) {
            // Active stream (paused or already playing; also a pause still in flight).
            self.player.send(PlayerCommand::SetPaused(false));
        } else if s.audio_loading && !s.paused {
            // Loading: make sure a queued pause doesn't hold it.
            self.player.send(PlayerCommand::SetPaused(false));
        } else if s.now_playing.is_some() {
            // Idle after finishing or a stop: start the loaded song again.
            self.player.send(PlayerCommand::TogglePause);
        }
        Ok(())
    }

    pub fn pause(&self) -> Result<()> {
        let s = self.player.snapshot();
        if s.playing || s.paused || s.audio_loading {
            // Covers a pause racing a Play: the load loop holds the track paused.
            self.player.send(PlayerCommand::SetPaused(true));
        }
        Ok(())
    }

    pub fn next(&self) -> Result<()> {
        self.player.next();
        Ok(())
    }

    pub fn prev(&self) -> Result<()> {
        self.player.previous();
        Ok(())
    }

    pub fn set_position_ms(&self, ms: u32) -> Result<()> {
        self.player.seek_ms(ms as u64);
        Ok(())
    }

    pub fn shuffle(&self, on: bool) -> Result<()> {
        self.player.set_shuffle(on);
        Ok(())
    }

    pub fn repeat(&self, on: bool) -> Result<()> {
        if on {
            if self.player.snapshot().repeat == RepeatMode::Off {
                self.player.set_repeat(RepeatMode::Context);
            }
        } else {
            self.player.set_repeat(RepeatMode::Off);
        }
        Ok(())
    }

    pub fn repeat_track(&self, on: bool) -> Result<()> {
        if on {
            self.player.set_repeat(RepeatMode::Track);
        } else if self.player.snapshot().repeat == RepeatMode::Track {
            self.player.set_repeat(RepeatMode::Context);
        }
        Ok(())
    }

    /// Sets the player volume (rustify-audio applies it to the output).
    pub fn set_volume(&self, volume: u16) -> Result<()> {
        self.player.set_volume(volume as f32 / 65535.);
        Ok(())
    }

    /// Resolves track URIs and appends them to Rustify's queue.
    pub fn queue_uris(&self, uris: &[String], next: bool) {
        let uris: Vec<String> = uris.to_vec();
        if uris.is_empty() {
            return;
        }
        let (api, player) = (self.api.clone(), self.player.clone());
        self.rt.spawn(async move {
            let tracks = catalog::load_tracks(&api, &uris).await;
            for t in tracks {
                if next {
                    player.play_next(t);
                } else {
                    player.add_to_queue(t);
                }
            }
        });
    }
}

pub fn audio_cache_dir() -> std::path::PathBuf {
    cache_dir().join("audio")
}

fn device_id() -> String {
    let path = config_dir().join("device_id");
    if let Ok(id) = std::fs::read_to_string(&path)
        && !id.trim().is_empty()
    {
        return id.trim().to_string();
    }
    let id = crate::model::random_hex(40);
    let _ = std::fs::create_dir_all(config_dir());
    let _ = std::fs::write(&path, &id);
    id
}

fn quality_of(q: Quality) -> rustify_core::spclient::AudioQuality {
    use rustify_core::spclient::AudioQuality;
    match q {
        Quality::Normal => AudioQuality::Normal,
        Quality::High => AudioQuality::High,
        Quality::VeryHigh => AudioQuality::VeryHigh,
    }
}

fn normalize_of(settings: &Settings) -> Option<rustify_core::VolumeLevel> {
    if !settings.normalize {
        return None;
    }
    Some(match settings.loudness {
        crate::config::Loudness::Quiet => rustify_core::VolumeLevel::Quiet,
        crate::config::Loudness::Normal => rustify_core::VolumeLevel::Normal,
        crate::config::Loudness::Loud => rustify_core::VolumeLevel::Loud,
    })
}

fn apply_dsp(player: &Player, dsp: &DspParams) {
    let s = dsp.get();
    // Glass's six bands are the same frequencies as Rustify's basic six-band EQ.
    player.set_equalizer(s.eq_enabled, s.gains);
    player.set_mono(s.mono);
}

#[derive(Clone)]
struct CachedContext {
    at: Instant,
    label: String,
    uri: String,
    tracks: Vec<Track>,
}

const CONTEXT_TTL: Duration = Duration::from_secs(600);
const CONTEXT_CACHE_MAX: usize = 8;

fn cache_get(cache: &Mutex<HashMap<String, CachedContext>>, key: &str) -> Option<CachedContext> {
    let mut map = cache.lock().ok()?;
    if let Some(c) = map.get(key) {
        if c.at.elapsed() < CONTEXT_TTL {
            return Some(c.clone());
        }
        map.remove(key);
    }
    None
}

fn cache_put(cache: &Mutex<HashMap<String, CachedContext>>, key: String, label: String, uri: String, tracks: Vec<Track>) {
    let Ok(mut map) = cache.lock() else { return };
    if map.len() >= CONTEXT_CACHE_MAX && !map.contains_key(&key) {
        if let Some(oldest) = map.iter().min_by_key(|(_, c)| c.at).map(|(k, _)| k.clone()) {
            map.remove(&oldest);
        }
    }
    map.insert(key, CachedContext { at: Instant::now(), label, uri, tracks });
}

/// Which URI a play body asks to start at.
fn target_uri(body: &Value) -> Option<String> {
    if let Some(u) = body["offset"]["uri"].as_str().filter(|u| !u.is_empty()) {
        return Some(u.to_string());
    }
    let index = body["offset"]["position"].as_u64().unwrap_or(0) as usize;
    body["uris"].as_array()?.get(index)?.as_str().map(str::to_string)
}

fn start_index(body: &Value, tracks: &[Track]) -> usize {
    let offset_uri = body["offset"]["uri"].as_str();
    let offset_pos = body["offset"]["position"].as_u64().map(|i| i as usize);
    offset_uri
        .and_then(|u| tracks.iter().position(|t| t.uri == u))
        .or_else(|| offset_pos.map(|i| i.min(tracks.len().saturating_sub(1))))
        .unwrap_or(0)
}

pub struct Engine {
    pub device_id: String,
    pub spirc: Controls,
    /// The data-only librespot session Glass shares for downloads, the DJ's voice
    /// clips and the existing audio-cache layout. It is never used for playback:
    /// all playback goes through the Rustify stack below.
    pub session: librespot_core::Session,
    player: Player,
    rustify_auth: AuthSession,
    api: ApiClient,
    contexts: Arc<Mutex<HashMap<String, CachedContext>>>,
    on_event: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    rt: tokio::runtime::Handle,
    connect: crate::rustify_connect::Receiver,
    gone: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
        self.ended.store(true, Ordering::SeqCst);
        self.connect.close();
        self.player.stop();
    }
}

/// A loaded play body: label, context URI, the playable tracks and where to start.
type Resolved = (String, String, Vec<Track>, usize);

impl Engine {
    pub async fn start(settings: &Settings, access_token: String, dsp: Arc<DspParams>, on_event: impl Fn(EngineEvent) + Send + Sync + 'static) -> Result<Self> {
        Self::start_with_auth(settings.clone(), access_token, None, None, dsp, on_event).await
    }

    /// Starts from librespot credentials (used by the debug probe): only the
    /// access token is taken from them; playback still runs on Rustify.
    pub async fn start_with(settings: &Settings, credentials: librespot_core::authentication::Credentials, dsp: Arc<DspParams>, on_event: impl Fn(EngineEvent) + Send + Sync + 'static) -> Result<Self> {
        let token = String::from_utf8(credentials.auth_data.clone()).map_err(|_| anyhow!("bad access token"))?;
        Self::start_with_auth(settings.clone(), token, None, None, dsp, on_event).await
    }

    /// Starts the Rustify player and the data session. With `auth`, the Rustify
    /// session's access token follows Glass's Keychain-backed refresh so a long
    /// session never runs out of its hour.
    pub async fn start_with_auth(
        settings: Settings,
        access_token: String,
        auth: Option<Arc<crate::auth::Auth>>,
        username: Option<String>,
        dsp: Arc<DspParams>,
        on_event: impl Fn(EngineEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        // Rustify's user data (device id, learned loudness, format access) lives in Glass's folder.
        rustify_core::user_data::set_data_dir(config_dir().join("rustify"));
        let _ = std::fs::create_dir_all(config_dir().join("rustify"));
        rustify_core::spclient::set_audio_quality(quality_of(settings.streaming_quality));
        crate::rustify_connect::set_device_name(&settings.device_name);

        let proxy = crate::config::proxy_url(&settings.proxy)?;
        let session_config = librespot_core::SessionConfig { client_id: settings.client_id.clone(), device_id: device_id(), proxy, autoplay: Some(settings.autoplay), ..Default::default() };
        // Data-only session: downloads and DJ clips keep using the existing cache format.
        let cache = librespot_core::cache::Cache::new(None::<std::path::PathBuf>, Some(config_dir()), Some(audio_cache_dir()), None).ok();
        let session = librespot_core::Session::new(session_config, cache);
        // The data-only librespot session is only used by Downloads and the DJ's voice
        // clips; playback does not need it. Connect it off the startup path, after a
        // moment's delay so the first screens' requests have the network to themselves.
        {
            let (s, creds) = (session.clone(), librespot_core::authentication::Credentials::with_access_token(access_token.clone()));
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1200)).await;
                if let Err(e) = s.connect(creds, false).await {
                    log::warn!("data session (downloads/DJ): {e}");
                }
            });
        }

        // The Rustify playback stack.
        let rustify_auth = match &auth {
            Some(a) => {
                let a = a.clone();
                let refresher: rustify_core::auth::Refresher = std::sync::Arc::new(move || {
                    let a = a.clone();
                    Box::pin(async move { a.bearer().await.map_err(|e| e.to_string()) })
                });
                AuthSession::from_refreshing(access_token.clone(), refresher)
            }
            None => AuthSession::from_access_token(access_token.clone()),
        };
        if let Some(user) = username.filter(|u| !u.trim().is_empty()) {
            rustify_auth.set_username(Some(user));
        } else {
            // Only needed to report listening history; never hold playback startup for it.
            let (s, token) = (rustify_auth.clone(), access_token.clone());
            tokio::spawn(async move {
                if let Ok(Some(user)) = tokio::time::timeout(Duration::from_secs(6), rustify_core::login::fetch_current_username(&token)).await {
                    s.set_username(Some(user));
                }
            });
        }
        let limit = (settings.cache_limit_mb.max(64) as u64) * 1024 * 1024;
        let audio_cache = AudioCache::new(audio_cache_dir().join("rustify"), limit);
        let player = Player::spawn_with(rustify_auth.clone(), audio_cache);
        player.set_volume(settings.volume.clamp(0.0, 1.0));
        player.set_autoplay(settings.autoplay);
        player.set_auto_advance(true);
        player.normalize(normalize_of(&settings));
        apply_dsp(&player, &dsp);
        // One HTTP pool for every catalog / queue / Connect-command request.
        let api = ApiClient::from_session(&rustify_auth);

        let gone = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let on_event: Arc<dyn Fn(EngineEvent) + Send + Sync> = Arc::new(on_event);
        let device_id = session.device_id().to_string();

        // Spotify Connect presence: Rustify's same-account receiver registers this
        // computer as a device, pushes its player state and accepts remote commands.
        let connect = crate::rustify_connect::Receiver::spawn_after(
            rustify_auth.clone(),
            crate::rustify_connect::Jobs { api: api.clone() },
            player.clone(),
            device_id.clone(),
            true,
            false,
            Duration::from_millis(700),
        );

        // What Rustify says happened -> Glass's EngineEvents.
        {
            let (player, on_event, dsp, gone) = (player.clone(), on_event.clone(), dsp.clone(), gone.clone());
            std::thread::Builder::new().name("glass-rustify-observer".into()).spawn(move || {
                observe(player, on_event, dsp, gone);
            })?;
        }

        let rt = tokio::runtime::Handle::current();
        let contexts = Arc::new(Mutex::new(HashMap::new()));
        Ok(Self {
            device_id,
            spirc: Controls { player: player.clone(), api: api.clone(), rt: rt.clone() },
            session,
            player,
            rustify_auth,
            api,
            contexts,
            on_event,
            rt,
            connect,
            gone,
            ended,
        })
    }

    /// The system output changed: carry on from the same place on the new default.
    pub fn reopen_output(&self) {
        self.player.refresh_output();
    }

    /// The engine can still play.
    pub fn running(&self) -> bool {
        !self.gone.load(Ordering::SeqCst) && !self.ended.load(Ordering::SeqCst) && !self.session.is_invalid()
    }

    /// Moves the song listed next at `from` to `to` (indices into the last
    /// `EngineEvent::Upcoming` list).
    pub fn move_next(&self, _uri: &str, from: usize, to: usize) -> Result<()> {
        self.player.move_upcoming(from, to);
        Ok(())
    }

    /// Plays a Web API play body (`context_uri` or `uris`, `offset`, `position_ms`)
    /// on this computer. Playable contexts that were loaded before come from the
    /// in-memory cache at once; a context not cached starts its target track as
    /// soon as that one track's metadata is in, while the full queue loads behind
    /// it (`AdoptContext` swaps the queue in without interrupting playback).
    pub fn load(&self, body: &Value, mode: PlayMode) -> Result<()> {
        self.player.set_shuffle(mode.shuffle);
        self.player.set_repeat(if mode.repeat_track {
            RepeatMode::Track
        } else if mode.repeat {
            RepeatMode::Context
        } else {
            RepeatMode::Off
        });
        let player = self.player.clone();
        let body = body.clone();
        let position_ms = body["position_ms"].as_u64().unwrap_or(0) as u32;
        let fallback_uri = body["offset"]["uri"].as_str().or_else(|| body["uris"][0].as_str()).or_else(|| body["context_uri"].as_str()).unwrap_or("").to_string();
        let context_key = body["context_uri"].as_str().filter(|c| !c.is_empty()).map(str::to_string);

        // Cached context: no network at all.
        if let Some(key) = context_key.as_deref()
            && let Some(cached) = cache_get(&self.contexts, key)
            && !cached.tracks.is_empty()
        {
            let start = start_index(&body, &cached.tracks);
            player.play_context(cached.label, cached.uri, cached.tracks, start);
            if position_ms > 0 {
                player.seek_ms(position_ms as u64);
            }
            return Ok(());
        }

        let api = self.api.clone();
        let contexts = self.contexts.clone();
        let on_event = self.on_event.clone();
        let gone = self.gone.clone();
        let generation = LOAD_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let rt = self.rt.clone();
        // (The caller is on the actor thread, outside the runtime: spawn onto it.)
        rt.spawn(async move {
            let is_context = context_key.as_deref().is_some_and(|c| !c.starts_with("spotify:track:") && !c.starts_with("spotify:episode:"));
            let multi_uris = body["uris"].as_array().is_some_and(|a| a.len() > 1);
            let fast_target = if is_context || multi_uris { target_uri(&body) } else { None };

            if let Some(target) = fast_target {
                // Start the target track's lookup and the full context in parallel.
                let full = {
                    let (api, body) = (api.clone(), body.clone());
                    tokio::spawn(async move { resolve_body(&api, &body).await })
                };
                let target_track = resolve_single_track(&api, &target).await;
                if gone.load(Ordering::SeqCst) || LOAD_GENERATION.load(Ordering::SeqCst) != generation {
                    full.abort();
                    return;
                }
                let started_fast = if let Some(track) = target_track {
                    log::info!("playback: target track resolved; starting playback while the rest of the context loads");
                    let ctx_uri = context_key.clone().unwrap_or_else(|| target.clone());
                    player.play_track_in(track, String::new(), ctx_uri);
                    if position_ms > 0 {
                        player.seek_ms(position_ms as u64);
                    }
                    true
                } else {
                    false
                };
                let resolved = full.await.ok().and_then(|r| r.ok());
                if gone.load(Ordering::SeqCst) || LOAD_GENERATION.load(Ordering::SeqCst) != generation {
                    return;
                }
                match resolved {
                    Some((label, uri, tracks, mut start)) if !tracks.is_empty() => {
                        if let Some(i) = tracks.iter().position(|t| t.uri == target) {
                            start = i;
                        }
                        if let Some(key) = context_key {
                            cache_put(&contexts, key, label.clone(), uri.clone(), tracks.clone());
                        }
                        if started_fast {
                            log::info!("playback: full context ready ({} tracks); adopting queue", tracks.len());
                            player.adopt_context(label, uri, tracks, start);
                        } else {
                            player.play_context(label, uri, tracks, start);
                            if position_ms > 0 {
                                player.seek_ms(position_ms as u64);
                            }
                        }
                    }
                    Some(_) => {
                        if !started_fast {
                            on_event(EngineEvent::Unavailable);
                        }
                    }
                    None => {
                        // If the single track started, it keeps playing alone; otherwise report
                        // the failure so Glass's recovery can retry.
                        if !started_fast {
                            log::warn!("playback: couldn't resolve what to play");
                            on_event(EngineEvent::Failed { uri: fallback_uri, position_ms });
                        }
                    }
                }
                return;
            }

            let resolved = resolve_body(&api, &body).await;
            if gone.load(Ordering::SeqCst) || LOAD_GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            match resolved {
                Ok((label, uri, tracks, start)) if !tracks.is_empty() => {
                    if let Some(key) = context_key {
                        cache_put(&contexts, key, label.clone(), uri.clone(), tracks.clone());
                    }
                    player.play_context(label, uri, tracks, start);
                    if position_ms > 0 {
                        player.seek_ms(position_ms as u64);
                    }
                }
                Ok(_) => {
                    log::warn!("playback: nothing playable in {}", body);
                    on_event(EngineEvent::Unavailable);
                }
                Err(e) => {
                    log::warn!("playback: couldn't resolve what to play: {e}");
                    on_event(EngineEvent::Failed { uri: fallback_uri, position_ms });
                }
            }
        });
        Ok(())
    }

    /// "Radio": the radio playlist of a seed (song, artist, album or playlist).
    pub fn load_radio(&self, seed_uri: &str) -> Result<()> {
        let api = self.api.clone();
        let player = self.player.clone();
        let seed = seed_uri.to_string();
        let on_event = self.on_event.clone();
        let gone = self.gone.clone();
        let generation = LOAD_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let rt = self.rt.clone();
        rt.spawn(async move {
            let sp = SpClient::new(api.clone());
            let pf = Pathfinder::new(api.clone());
            let radio = async {
                let list = sp.radio_playlist(&seed).await?;
                let page = catalog::load_playlist_for(&sp, &api, &list, None).await?;
                Ok::<_, rustify_core::SpotifyError>((page.title, list, page.tracks))
            }
            .await;
            let (label, uri, tracks) = match radio {
                Ok(v) if !v.2.is_empty() => v,
                _ => match catalog::load_track(&pf, &seed).await {
                    Ok(t) => (t.title.clone(), seed.clone(), vec![t]),
                    Err(e) => {
                        if !gone.load(Ordering::SeqCst) && LOAD_GENERATION.load(Ordering::SeqCst) == generation {
                            log::warn!("radio: {e}");
                            on_event(EngineEvent::Failed { uri: seed.clone(), position_ms: 0 });
                        }
                        return;
                    }
                },
            };
            if gone.load(Ordering::SeqCst) || LOAD_GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            player.play_context(label, uri, tracks, 0);
        });
        Ok(())
    }

    /// Adds songs to the queue (`next`: play next, otherwise at the end).
    pub fn queue_uris(&self, uris: &[String], next: bool) {
        self.spirc.queue_uris(uris, next);
    }

    /// The metadata of what is playing and what is coming next, Web-API shaped.
    /// (The iPhone's queue view uses this; the desktop app reads its queue from
    /// Spotify's Connect state.)
    pub fn upcoming_items(&self) -> Vec<Value> {
        let s = self.player.snapshot();
        let mut out = Vec::new();
        if let Some(t) = &s.now_playing {
            out.push(track_item(t));
        }
        for u in s.upcoming.iter() {
            out.push(track_item(&u.track));
        }
        out
    }

}

static LOAD_GENERATION: AtomicU64 = AtomicU64::new(0);

/// When the local player last began/resumed playing (monotonic).
static LAST_START: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Whether Spotify has granted a PlayPlay key since the app started (or since
/// `forget_keys`). A refusal on an account that gets keys is most likely a passing
/// one; on an account that has never been given a key it is how Spotify treats it.
static KEY_GRANTED: AtomicBool = AtomicBool::new(false);

/// For another account signing in.
pub fn forget_keys() {
    KEY_GRANTED.store(false, Ordering::SeqCst);
}

fn mark_playback_started() {
    if let Ok(mut g) = LAST_START.lock() {
        *g = Some(Instant::now());
    }
}

/// Whether local playback began/resumed within `d` (used to ignore a stray remote
/// pause that another Spotify client sends right as this device becomes active).
pub(crate) fn playback_started_within(d: Duration) -> bool {
    LAST_START.lock().ok().and_then(|g| *g).is_some_and(|t| t.elapsed() < d)
}

async fn resolve_single_track(api: &ApiClient, uri: &str) -> Option<Track> {
    let pf = Pathfinder::new(api.clone());
    if uri.starts_with("spotify:episode:") {
        if let Ok(ep) = rustify_core::podcast::load_episode(&pf, uri).await {
            return Some(ep.as_track());
        }
    }
    if let Ok(t) = catalog::load_track(&pf, uri).await {
        return Some(t);
    }
    catalog::load_tracks(api, &[uri.to_string()]).await.into_iter().next()
}

async fn resolve_body(api: &ApiClient, body: &Value) -> Result<Resolved> {
    let api = api.clone();
    let sp = SpClient::new(api.clone());
    let pf = Pathfinder::new(api.clone());
    let offset_uri = body["offset"]["uri"].as_str().map(str::to_string);
    let offset_pos = body["offset"]["position"].as_u64().map(|i| i as usize);
    let mut tracks: Vec<Track>;
    let label: String;
    let uri: String;
    if let Some(arr) = body["uris"].as_array() {
        let uris: Vec<String> = arr.iter().filter_map(|u| u.as_str().map(str::to_string)).collect();
        uri = offset_uri.clone().unwrap_or_else(|| uris.first().cloned().unwrap_or_default());
        let loaded = catalog::load_tracks(&api, &uris).await;
        label = loaded.first().map(|t| t.title.clone()).unwrap_or_else(|| "Queue".into());
        tracks = loaded;
    } else if let Some(ctx) = body["context_uri"].as_str() {
        uri = ctx.to_string();
        let kind = ctx.split(':').nth(1).unwrap_or("");
        match kind {
            "album" => {
                let page = catalog::load_album(&pf, ctx).await?;
                label = page.title;
                tracks = page.tracks;
            }
            "artist" => {
                let page = catalog::load_artist(&pf, ctx).await?;
                label = page.name;
                tracks = page.top_tracks;
            }
            "collection" => {
                let page = catalog::load_liked_songs_for(&sp, &api, None).await?;
                label = "Liked Songs".into();
                tracks = page.tracks;
            }
            "show" => {
                let page = rustify_core::podcast::load_show(&pf, ctx, 0, 100).await?;
                label = page.show.name;
                tracks = page.episodes.iter().map(|e| e.as_track()).collect();
            }
            "episode" => {
                let ep = rustify_core::podcast::load_episode(&pf, ctx).await?;
                label = ep.name.clone();
                tracks = vec![ep.as_track()];
            }
            "track" => {
                let t = catalog::load_track(&pf, ctx).await?;
                label = t.title.clone();
                tracks = vec![t];
            }
            "user" if ctx.ends_with(":collection") => {
                let page = catalog::load_liked_songs_for(&sp, &api, None).await?;
                label = "Liked Songs".into();
                tracks = page.tracks;
            }
            _ => {
                let page = catalog::load_playlist_for(&sp, &api, ctx, None).await?;
                label = page.title;
                tracks = page.tracks;
            }
        }
        // A context whose owner asked for autoplay behaves like Rustify's context play.
        if ctx.starts_with("spotify:show:") || ctx.starts_with("spotify:episode:") {
            tracks.retain(|t| t.playable || t.duration_ms > 0);
        }
    } else {
        return Err(anyhow!("nothing to play"));
    }
    let start = offset_uri
        .as_deref()
        .and_then(|u| tracks.iter().position(|t| t.uri == u))
        .or_else(|| offset_pos.map(|i| i.min(tracks.len().saturating_sub(1))))
        .or_else(|| offset_uri.as_deref().and_then(|u| tracks.iter().position(|t| t.uri == u)))
        .unwrap_or(0);
    Ok((label, uri, tracks, start))
}

/// Rustify `Track` -> the Web-API-shaped item Glass's UI reads.
fn track_item(t: &Track) -> Value {
    let id = t.uri.rsplit(':').next().unwrap_or("").to_string();
    let episode = t.uri.starts_with("spotify:episode:");
    let artists: Vec<Value> = t
        .artists
        .iter()
        .map(|a| {
            let aid = a.uri.rsplit(':').next().unwrap_or("").to_string();
            json!({ "name": a.name, "uri": a.uri, "id": aid, "type": "artist" })
        })
        .collect();
    let images: Vec<Value> = t.art.sources.iter().map(|s| json!({ "url": s.url, "width": s.width, "height": s.height })).collect();
    let mut item = json!({
        "type": if episode { "episode" } else { "track" },
        "uri": t.uri,
        "id": id,
        "name": t.title,
        "duration_ms": t.duration_ms,
        "explicit": t.explicit,
        "artists": artists,
        "album": {
            "name": t.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            "uri": t.album.as_ref().map(|a| a.uri.clone()).unwrap_or_default(),
            "images": images,
        },
    });
    if episode {
        item["show"] = json!({ "name": t.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(), "images": images });
    }
    item
}

/// Watches Rustify's immutable `PlayerState` snapshot and turns what changed into
/// the events Glass's `App` handles, while applying live DSP settings.
fn observe(player: Player, on_event: Arc<dyn Fn(EngineEvent) + Send + Sync>, dsp: Arc<DspParams>, gone: Arc<AtomicBool>) {
    let mut last_uri: Option<String> = None;
    let mut last_gen: u64 = 0;
    let mut last_playing = false;
    let mut last_paused = false;
    let mut last_active = false;
    let mut last_position: u64 = 0;
    let mut last_position_at = Instant::now();
    // Start from the snapshot the player was spawned with so an engine that merely
    // started doesn't announce default shuffle/repeat over the app's state.
    let initial = player.snapshot();
    let mut last_shuffle: Option<bool> = Some(initial.shuffle);
    let mut last_repeat: Option<RepeatMode> = Some(initial.repeat);
    let mut last_upcoming: Vec<(String, bool)> = initial
        .upcoming
        .iter()
        .map(|u| (u.track.uri.clone(), matches!(u.source, rustify_player::UpcomingSource::UserQueue(_))))
        .collect();
    let mut last_error_serial: u64 = initial.error_serial;
    let mut last_volume: f32 = initial.volume;
    let mut last_dsp = dsp.get();
    let mut key_refusal_retries: u32 = 0;
    let mut retry_at: Option<Instant> = None;
    let mut retry_serial: u64 = 0;
    let mut retry_uri: Option<String> = None;
    loop {
        if gone.load(Ordering::SeqCst) {
            break;
        }
        let s = player.snapshot();

        // A refused key on an account Spotify has been giving keys to is often a
        // temporary hold. Ask again after the same waits the librespot player used
        // (3 s, then 7 s) before telling the app.
        if let Some(at) = retry_at
            && Instant::now() >= at
        {
            retry_at = None;
            let same = s.error_serial == retry_serial && s.now_playing.as_ref().map(|t| t.uri.as_str()) == retry_uri.as_deref();
            if same && s.error.is_some() && !s.paused {
                log::info!("playback: asking Spotify for the audio key again");
                player.reload_audio();
            }
        }

        // Live DSP: Glass writes DspParams from its settings (EQ / mono).
        let d = dsp.get();
        if d.eq_enabled != last_dsp.eq_enabled || d.gains != last_dsp.gains {
            player.set_equalizer(d.eq_enabled, d.gains);
        }
        if d.mono != last_dsp.mono {
            player.set_mono(d.mono);
        }
        last_dsp = d;

        let uri = s.now_playing.as_ref().map(|t| t.uri.clone());
        let track_changed = uri != last_uri || (uri.is_some() && s.playback_generation != last_gen && s.playback_generation != 0);
        if uri != last_uri {
            key_refusal_retries = 0;
            retry_at = None;
        }
        let force_upcoming = track_changed;
        if track_changed {
            if let Some(t) = &s.now_playing {
                on_event(EngineEvent::Track(track_item(t)));
                if s.audio_loading || !s.playing {
                    on_event(EngineEvent::Loading { uri: t.uri.clone() });
                }
            }
        }
        last_uri = uri.clone();
        last_gen = s.playback_generation;

        let playing = s.playing && !s.paused;
        let paused = s.paused;
        let active = s.playing || s.paused || s.audio_loading;
        if playing && (!last_playing || track_changed) {
            KEY_GRANTED.store(true, Ordering::SeqCst);
            key_refusal_retries = 0;
            retry_at = None;
            mark_playback_started();
            if let Some(u) = &uri {
                log::info!("player: playing {u} at {} ms", s.position_ms);
                on_event(EngineEvent::Playing { uri: u.clone(), position_ms: s.position_ms as u32 });
                last_position = s.position_ms;
                last_position_at = Instant::now();
            }
        } else if paused && (!last_paused || track_changed) {
            log::info!("player: paused at {} ms", s.position_ms);
            on_event(EngineEvent::Paused { position_ms: s.position_ms as u32 });
            last_position = s.position_ms;
            last_position_at = Instant::now();
        }
        if !active && last_active {
            log::info!("player: stopped");
            on_event(EngineEvent::Stopped);
        }
        // Periodic position correction while playing (the app extrapolates between them).
        if playing {
            if s.position_ms != last_position && s.position_ms.abs_diff(last_position) > 1200 {
                on_event(EngineEvent::Position { position_ms: s.position_ms as u32 });
                last_position = s.position_ms;
                last_position_at = Instant::now();
            } else if last_position_at.elapsed() >= Duration::from_secs(1) {
                on_event(EngineEvent::Position { position_ms: s.position_ms as u32 });
                last_position = s.position_ms;
                last_position_at = Instant::now();
            }
        }
        last_playing = playing;
        last_paused = paused;
        last_active = active;

        if (s.volume - last_volume).abs() > 0.002 {
            last_volume = s.volume;
            on_event(EngineEvent::Volume((s.volume.clamp(0.0, 1.0) * 65535.0).round() as u16));
        }
        if last_shuffle != Some(s.shuffle) {
            last_shuffle = Some(s.shuffle);
            on_event(EngineEvent::Shuffle(s.shuffle));
        }
        if last_repeat != Some(s.repeat) {
            last_repeat = Some(s.repeat);
            on_event(EngineEvent::Repeat { context: s.repeat != RepeatMode::Off, track: s.repeat == RepeatMode::Track });
        }
        let mut upcoming: Vec<(String, bool)> = Vec::new();
        for u in s.upcoming.iter() {
            let queued = matches!(u.source, rustify_player::UpcomingSource::UserQueue(_));
            upcoming.push((u.track.uri.clone(), queued));
        }
        if upcoming != last_upcoming || force_upcoming {
            last_upcoming = upcoming.clone();
            on_event(EngineEvent::Upcoming(upcoming));
        }
        if s.error_serial != last_error_serial {
            last_error_serial = s.error_serial;
            if let Some(err) = &s.error {
                let current = uri.clone().unwrap_or_default();
                let pos = s.position_ms as u32;
                if let Some(why) = err.strip_prefix("Audio output error: ") {
                    on_event(EngineEvent::Output(why.to_string()));
                } else if err.contains("http status 403") || err.contains("403") && err.to_ascii_lowercase().contains("licen") {
                    let granted = KEY_GRANTED.load(Ordering::SeqCst);
                    const WAITS: [u64; 2] = [3_000, 7_000];
                    if granted && (key_refusal_retries as usize) < WAITS.len() {
                        let wait = WAITS[key_refusal_retries as usize];
                        key_refusal_retries += 1;
                        retry_at = Some(Instant::now() + Duration::from_millis(wait));
                        retry_serial = s.error_serial;
                        retry_uri = uri.clone();
                        log::info!("playback: Spotify refused the audio key for {current}; asking again in {wait} ms");
                    } else {
                        retry_at = None;
                        key_refusal_retries = 0;
                        log::info!("playback: Spotify refused the audio key for {current}");
                        on_event(EngineEvent::Refused { uri: current, position_ms: pos, granted });
                    }
                } else {
                    retry_at = None;
                    on_event(EngineEvent::Failed { uri: current, position_ms: pos });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}
