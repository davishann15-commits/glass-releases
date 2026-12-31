//! Same-account Spotify Connect receiver. No LAN listener or pairing credentials.
mod ab_repeat;
pub(crate) use ab_repeat::{AbKey, RemoteAbRepeat};
mod commands;
mod event_sender;
mod pace;
mod state;

use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
include!(concat!(env!("OUT_DIR"), "/connect/mod.rs"));
use protobuf::{Message, MessageField};
use rustify_core::catalog::Track;
use rustify_core::{user_data, ApiClient, AuthSession};
use rustify_player::{Player, PlayerCommand, PlayerState, RepeatMode};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_tungstenite::{
    tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        http::HeaderValue,
        protocol::Role,
        Message as Frame,
    },
    WebSocketStream,
};
use uuid::Uuid;
use wire::*;

/// The catalog client the remote commands (Play/Transfer from another device) use.
#[derive(Clone)]
pub struct Jobs {
    pub api: ApiClient,
}

fn tr(s: &str) -> &str {
    s
}

const BASE: &str = "https://spclient.wg.spotify.com/connect-state/v1";
type Socket = WebSocketStream<reqwest::Upgraded>;
type Result<T> = std::result::Result<T, &'static str>;

fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn ab_clock_ms() -> u64 { timestamp() }

// Only labels, `commands::shape` and numbers. Transport errors may contain the access token.
fn diagnostic(event: &str, detail: u64) {
    use std::io::Write;
    if cfg!(test) {
        return;
    }
    let path = user_data::data_dir().join("connect.log");
    let reset = path.metadata().is_ok_and(|m| m.len() >= 64 * 1024);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(reset)
        .append(!reset)
        .open(path)
    {
        let _ = writeln!(file, "{} {event} {detail}", timestamp());
    }
}

static DEVICE_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn set_device_name(name: &str) {
    if !name.trim().is_empty() {
        let _ = DEVICE_NAME.set(name.trim().to_string());
    }
}

pub(super) fn device_name() -> &'static str {
    DEVICE_NAME.get_or_init(|| "Glass".to_string()).as_str()
}

fn device(id: &str, volume: f32) -> DeviceInfo {
    DeviceInfo {
        name: device_name().into(),
        device_id: id.into(),
        device_type: DeviceType::SMARTPHONE.into(),
        device_software_version: rustify_core::client::SPOTIFY_DESKTOP_VERSION.into(),
        spirc_version: "3.2.6".into(),
        volume: (volume.clamp(0., 1.) * 65535.).round() as u32,
        can_play: true,
        // A private session keeps playback out of Spotify's own Discord card
        // (which would duplicate Rustify's activity); our event sender still
        // reports listening history and stats. `Publisher::private` lifts it.
        is_private_session: true,
        client_id: "65b708073fc0480ea92a077233ca87bd".into(),
        brand: "Apple".into(),
        model: "iPhone".into(),
        license: "premium".into(),
        capabilities: MessageField::some(Capabilities {
            can_be_player: true,
            is_controllable: true,
            is_observable: true,
            volume_steps: 100,
            command_acks: true,
            needs_full_player_state: true,
            supports_playlist_v2: true,
            supports_transfer_command: true,
            supports_command_request: true,
            supports_set_options_command: true,
            supports_gzip_pushes: true,
            supports_ping_request: true,
            supported_types: vec!["audio/track".into(), "audio/episode".into()],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DeviceKind {
    #[default]
    Unknown,
    Computer,
    Tablet,
    Phone,
    Speaker,
    Tv,
    Avr,
    Stb,
    AudioDongle,
    GameConsole,
    CastVideo,
    CastAudio,
    Automobile,
    Smartwatch,
    Chromebook,
    CarThing,
    Observer,
    HomeThing,
    Other,
}

impl DeviceKind {
    fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::Computer,
            2 => Self::Tablet,
            3 => Self::Phone,
            4 => Self::Speaker,
            5 => Self::Tv,
            6 => Self::Avr,
            7 => Self::Stb,
            8 => Self::AudioDongle,
            9 => Self::GameConsole,
            10 => Self::CastVideo,
            11 => Self::CastAudio,
            12 => Self::Automobile,
            13 => Self::Smartwatch,
            14 => Self::Chromebook,
            101 => Self::CarThing,
            102 => Self::Observer,
            103 => Self::HomeThing,
            100 => Self::Other,
            _ => Self::Unknown,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Computer => "Computer",
            Self::Tablet => "Tablet",
            Self::Phone => "Phone",
            Self::Speaker => "Speaker",
            Self::Tv | Self::CastVideo => "TV",
            Self::Avr => "Receiver",
            Self::Stb => "Set-top box",
            Self::AudioDongle | Self::CastAudio => "Audio device",
            Self::GameConsole => "Game console",
            Self::Automobile | Self::CarThing => "Car",
            Self::Smartwatch => "Smartwatch",
            Self::Chromebook => "Chromebook",
            Self::Observer => "Observer",
            Self::HomeThing => "Smart home device",
            Self::Other | Self::Unknown => "Device",
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Default, Debug)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub volume_raw: u32,
    pub is_active: bool,
    pub is_self: bool,
    pub is_offline: bool,
    pub is_group: bool,
    pub is_private_session: bool,
    pub can_play: bool,
    pub can_be_controlled: bool,
    pub can_transfer: bool,
    pub disable_volume: bool,
    pub can_logout: bool,
    pub can_rename: bool,
    pub brand: String,
    pub model: String,
    pub software_version: String,
    pub supported_types: Vec<String>,
}

impl DeviceView {
    pub fn volume(&self) -> f32 {
        (self.volume_raw as f32 / 65535.).clamp(0., 1.)
    }
    pub fn subtitle(&self) -> String {
        if self.is_self {
            return tr("This computer").into();
        }
        if self.is_offline {
            return tr("Offline").into();
        }
        let kind = self.kind.label();
        let hardware = [self.brand.trim(), self.model.trim()]
            .into_iter()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("spotify"))
            .collect::<Vec<_>>()
            .join(" ");
        let label = tr(kind);
        if hardware.is_empty() || hardware.eq_ignore_ascii_case(kind) {
            label.into()
        } else {
            format!("{label} · {hardware}")
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Default, Debug)]
pub struct RemoteTrackView {
    pub uri: String,
    pub uid: String,
    pub provider: String,
    pub metadata: HashMap<String, String>,
    pub album_uri: String,
    pub artist_uri: String,
}

#[allow(dead_code)]
#[derive(Clone, Default, Copy, Debug)]
pub struct RemoteRestrictions {
    pub pause: bool,
    pub resume: bool,
    pub seek: bool,
    pub skip_prev: bool,
    pub skip_next: bool,
    pub shuffle: bool,
    pub repeat: bool,
    pub add_queue: bool,
    pub transfer: bool,
    pub remote_control: bool,
}

#[allow(dead_code)]
#[derive(Clone, Default, Debug)]
pub struct RemotePlayerView {
    pub context_uri: String,
    pub context_url: String,
    pub context_metadata: HashMap<String, String>,
    pub page_metadata: HashMap<String, String>,
    pub track: RemoteTrackView,
    pub prev: Vec<RemoteTrackView>,
    pub next: Vec<RemoteTrackView>,
    pub index_track: u32,
    pub timestamp_ms: i64,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub playback_speed: f64,
    pub is_playing: bool,
    pub is_paused: bool,
    pub is_buffering: bool,
    pub playback_id: String,
    pub session_id: String,
    pub shuffle: bool,
    pub repeat_context: bool,
    pub repeat_track: bool,
    pub restrictions: RemoteRestrictions,
}

impl RemotePlayerView {
    pub fn is_active_playing(&self) -> bool {
        self.is_playing && !self.is_paused
    }
    fn limit_position(&self, ms: u64) -> u64 {
        let end = if self.duration_ms > 0 { self.duration_ms } else { i64::MAX };
        ms.min(end as u64)
    }
    pub fn position_at(&self, now_ms: u64) -> u64 {
        let mut pos = self.position_ms.max(0) as f64;
        if self.is_active_playing() && self.playback_speed > 0. {
            let elapsed = now_ms as i64 - self.timestamp_ms;
            if elapsed > 0 && elapsed < 86_400_000 {
                pos += elapsed as f64 * self.playback_speed;
            }
        }
        self.limit_position(pos as u64)
    }
}

#[allow(dead_code)]
#[derive(Clone, Default, Debug)]
pub struct ClusterView {
    pub active_device_id: String,
    pub player: RemotePlayerView,
    pub devices: Vec<DeviceView>,
    pub changed_timestamp_ms: i64,
    pub server_timestamp_ms: i64,
    pub needs_state_updates: bool,
    pub received_ms: u64,
}

impl ClusterView {
    pub fn device(&self, id: &str) -> Option<&DeviceView> {
        self.devices.iter().find(|d| d.id == id)
    }
    pub fn active(&self) -> Option<&DeviceView> {
        self.device(&self.active_device_id)
    }
    pub fn active_is_remote(&self, local_id: &str) -> bool {
        !self.active_device_id.is_empty() && self.active_device_id != local_id
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConnectState {
    pub local_id: String,
    pub enabled: bool,
    pub connected: bool,
    pub status: String,
    pub cluster: Option<ClusterView>,
    pub revision: u64,
    pub error_seq: u64,
    pub error: Option<String>,
}

fn remote_track(t: &ProvidedTrack) -> RemoteTrackView {
    RemoteTrackView {
        uri: t.uri.clone(),
        uid: t.uid.clone(),
        provider: t.provider.clone(),
        metadata: t
            .metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        album_uri: t.album_uri.clone(),
        artist_uri: t.artist_uri.clone(),
    }
}

fn restrictions(r: &Restrictions) -> RemoteRestrictions {
    RemoteRestrictions {
        pause: !r.disallow_pausing_reasons.is_empty(),
        resume: !r.disallow_resuming_reasons.is_empty(),
        seek: !r.disallow_seeking_reasons.is_empty(),
        skip_prev: !r.disallow_skipping_prev_reasons.is_empty(),
        skip_next: !r.disallow_skipping_next_reasons.is_empty(),
        shuffle: !r.disallow_toggling_shuffle_reasons.is_empty(),
        repeat: !r.disallow_toggling_repeat_context_reasons.is_empty()
            || !r.disallow_toggling_repeat_track_reasons.is_empty(),
        add_queue: !r.disallow_add_to_queue_reasons.is_empty(),
        transfer: !r.disallow_transferring_playback_reasons.is_empty(),
        remote_control: !r.disallow_remote_control_reasons.is_empty(),
    }
}

fn remote_player(p: &RemoteState) -> RemotePlayerView {
    let opts = &p.options;
    RemotePlayerView {
        context_uri: p.context_uri.clone(),
        context_url: p.context_url.clone(),
        context_metadata: p
            .context_metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        page_metadata: p
            .page_metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        track: remote_track(&p.track),
        prev: p.prev_tracks.iter().map(remote_track).collect(),
        next: p.next_tracks.iter().map(remote_track).collect(),
        index_track: p.index.track,
        timestamp_ms: p.timestamp,
        position_ms: p.position_as_of_timestamp,
        duration_ms: p.duration,
        playback_speed: if p.playback_speed <= 0. {
            1.
        } else {
            p.playback_speed
        },
        is_playing: p.is_playing,
        is_paused: p.is_paused,
        is_buffering: p.is_buffering,
        playback_id: p.playback_id.clone(),
        session_id: p.session_id.clone(),
        shuffle: opts.shuffling_context,
        repeat_context: opts.repeating_context,
        repeat_track: opts.repeating_track,
        restrictions: restrictions(&p.restrictions),
    }
}

/// Some speakers send no name of their own, only aliases, and Spotify then puts
/// the device ID in `name`. So the selected alias goes first, then the device's
/// own alias before a group's.
fn shown_name(d: &DeviceInfo) -> String {
    d.device_aliases
        .values()
        .filter(|a| !a.display_name.trim().is_empty())
        .min_by_key(|a| (a.id != d.selected_alias_id, a.is_group, a.id))
        .map(|a| &a.display_name)
        .or(Some(&d.name).filter(|name| !name.is_empty()))
        .cloned()
        .unwrap_or_else(|| tr("Device").into())
}

fn device_view(id: &str, d: &DeviceInfo, active: &str, local_id: &str) -> DeviceView {
    let caps = &d.capabilities;
    let offline = d.is_offline;
    let controllable = caps.is_controllable && !offline && !caps.connect_disabled;
    DeviceView {
        id: id.into(),
        name: shown_name(d),
        kind: DeviceKind::from_raw(d.device_type.enum_value_or_default() as i32),
        volume_raw: d.volume.min(65535),
        is_active: id == active,
        is_self: id == local_id,
        is_offline: offline,
        is_group: d.is_group,
        is_private_session: d.is_private_session,
        can_play: d.can_play,
        can_be_controlled: controllable,
        can_transfer: d.can_play
            && !offline
            && d.disallow_transfer_reasons.is_empty()
            && !caps.connect_disabled,
        disable_volume: caps.disable_volume,
        can_logout: caps.supports_logout,
        can_rename: caps.supports_rename,
        brand: d.brand.clone(),
        model: d.model.clone(),
        software_version: d.device_software_version.clone(),
        supported_types: caps.supported_types.clone(),
    }
}

fn cluster_view(c: &Cluster, local_id: &str) -> ClusterView {
    let mut devices: Vec<DeviceView> = c
        .device
        .iter()
        .map(|(id, d)| device_view(id, d, &c.active_device_id, local_id))
        .collect();
    devices.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.is_offline.cmp(&b.is_offline))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    ClusterView {
        active_device_id: c.active_device_id.clone(),
        player: remote_player(&c.player_state),
        devices,
        changed_timestamp_ms: c.changed_timestamp_ms,
        server_timestamp_ms: c.server_timestamp_ms,
        needs_state_updates: c.needs_state_updates,
        received_ms: timestamp(),
    }
}

fn payload(value: &Value) -> Option<Vec<u8>> {
    const LIMIT: usize = 2 * 1024 * 1024;
    let encoded = value.as_str()?;
    if encoded.len() > LIMIT * 2 {
        return None;
    }
    let data = STANDARD.decode(encoded).ok()?;
    if !data.starts_with(&[0x1f, 0x8b]) {
        return (data.len() <= LIMIT).then_some(data);
    }
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&data[..])
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut out)
        .ok()?;
    (out.len() <= LIMIT).then_some(out)
}

/// Opens a WebSocket through `http`, because tungstenite knows no proxies.
async fn dealer_socket(http: &reqwest::Client, url: reqwest::Url) -> Result<Socket> {
    let key = generate_key();
    // Never propagate transport errors: the handshake URL contains a bearer token.
    let response = http
        .get(url)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key)
        .header("User-Agent", rustify_core::client::SPOTIFY_USER_AGENT)
        .header("App-Platform", "Win32")
        .header("Spotify-App-Version", rustify_core::client::SPOTIFY_DESKTOP_VERSION)
        .send()
        .await
        .map_err(|_| "Dealer unavailable")?;
    let accept = response.headers().get("Sec-WebSocket-Accept");
    if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS
        || accept.is_none_or(|a| a.as_bytes() != derive_accept_key(key.as_bytes()).as_bytes())
    {
        return Err("Dealer unavailable");
    }
    let upgraded = response.upgrade().await.map_err(|_| "Dealer unavailable")?;
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await)
}

async fn receive(socket: &mut Socket) -> Result<Value> {
    loop {
        match socket.next().await {
            Some(Ok(Frame::Text(text))) => {
                if let Ok(value) = serde_json::from_str(&text) {
                    return Ok(value);
                }
            }
            Some(Ok(Frame::Ping(_))) => socket.flush().await.map_err(|_| "Disconnected")?,
            Some(Ok(Frame::Pong(_))) => return Ok(json!({"type":"pong"})),
            Some(Ok(Frame::Close(frame))) => {
                diagnostic(
                    "Dealer close code",
                    frame.map_or(0, |f| u16::from(f.code) as u64),
                );
                return Err("Dealer closed connection");
            }
            Some(Ok(_)) => continue,
            _ => return Err("Disconnected"),
        }
    }
}

#[derive(Clone)]
struct Client {
    connection: String,
    id: String,
    session: AuthSession,
    http: reqwest::Client,
    /// Seconds that Spotify asked to wait with the last refusal, or 0.
    wait: Arc<std::sync::atomic::AtomicU64>,
}

fn http_client() -> Result<reqwest::Client> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("app-platform", HeaderValue::from_static("Win32"));
    rustify_core::proxy::client_builder()
        .timeout(Duration::from_secs(8))
        .pool_idle_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .default_headers(headers)
        .user_agent(rustify_core::client::SPOTIFY_USER_AGENT)
        .build()
        .map_err(|_| "HTTP unavailable")
}

struct Link {
    socket: Socket,
    client: Client,
}

impl Link {
    async fn open(session: &AuthSession, id: &str) -> Result<Self> {
        let token = session.token().await.map_err(|_| "Sign in again")?;
        let mut url = reqwest::Url::parse("https://dealer.g2.spotify.com:443/").unwrap();
        url.query_pairs_mut().append_pair("access_token", &token);
        // No redirects: the next request would carry this URL as its referer.
        let http = rustify_core::proxy::client_builder()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "HTTP unavailable")?;
        let mut socket = dealer_socket(&http, url).await?;
        let hello = receive(&mut socket).await?;
        let connection = hello["headers"]["Spotify-Connection-Id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Missing connection ID")?;
        let http = http_client()?;
        Ok(Self {
            socket,
            client: Client {
                connection: connection.into(),
                id: id.into(),
                session: session.clone(),
                http,
                wait: Default::default(),
            },
        })
    }

    // Not `async`: the future would hold the socket, which is not `Sync`, and could not be spawned.
    fn put<'a>(&'a self, state: &'a PutStateRequest) -> impl Future<Output = Result<Cluster>> + 'a {
        self.client.put(state)
    }

    fn cluster(&self) -> impl Future<Output = Result<Cluster>> + '_ {
        self.client.cluster()
    }

    async fn close(&mut self) -> Result<()> {
        let result = self
            .client
            .request(
                reqwest::Method::DELETE,
                &format!("devices/{}", self.client.id),
                vec![],
            )
            .await;
        let _ = self.socket.close(None).await;
        result.map(|_| ())
    }
}

impl Client {
    async fn request(&self, method: reqwest::Method, path: &str, body: Vec<u8>) -> Result<Vec<u8>> {
        let token = self.session.token().await.map_err(|_| "Sign in again")?;
        let kind = match method.as_str() {
            "PUT" if path.contains("/inactive") => "Inactive HTTP",
            "PUT" => "State HTTP",
            "DELETE" => "Delete HTTP",
            _ => "Cluster HTTP",
        };
        let resp = self
            .http
            .request(method, format!("{BASE}/{path}"))
            .bearer_auth(&token)
            .header("X-Spotify-Connection-Id", &self.connection)
            .header("Content-Type", "application/x-protobuf")
            .header("Accept", "application/x-protobuf")
            .header(reqwest::header::CONTENT_LENGTH, body.len())
            .body(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "State request timed out"
                } else {
                    "Connect unavailable"
                }
            })?;
        if !resp.status().is_success() {
            diagnostic(kind, resp.status().as_u16() as u64);
        }
        match resp.status().as_u16() {
            200..=299 => resp
                .bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|_| "Incomplete response"),
            401 => {
                let _ = self.session.refresh_after_unauthorized(&token).await;
                Err("Refreshing session")
            }
            403 => Err("Connect access denied"),
            429 => Err("Rate limited"),
            _ => Err("Connect request failed"),
        }
    }

    async fn put(&self, state: &PutStateRequest) -> Result<Cluster> {
        let body = state.write_to_bytes().map_err(|_| "Invalid state")?;
        let data = self
            .request(reqwest::Method::PUT, &format!("devices/{}", self.id), body)
            .await?;
        Cluster::parse_from_bytes(&data).map_err(|_| "Invalid cluster")
    }

    async fn cluster(&self) -> Result<Cluster> {
        let data = self
            .request(
                reqwest::Method::GET,
                &format!("cluster?device_id={}", self.id),
                vec![],
            )
            .await?;
        Cluster::parse_from_bytes(&data).map_err(|_| "Invalid cluster")
    }

    async fn json_request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &Value,
    ) -> Result<Vec<u8>> {
        let token = self.session.token().await.map_err(|_| "Sign in again")?;
        let resp = self
            .http
            .request(method, format!("{BASE}/{path}"))
            .bearer_auth(&token)
            .header("X-Spotify-Connection-Id", &self.connection)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "Connect request timed out"
                } else {
                    "Connect unavailable"
                }
            })?;
        let status = resp.status().as_u16();
        if !(200..=299).contains(&status) {
            let kind = if path.contains("/transfer/") {
                "Transfer HTTP"
            } else if path.contains("/volume/") {
                "Volume HTTP"
            } else {
                "Command HTTP"
            };
            diagnostic(kind, status as u64);
        }
        if status == 429 {
            let after = resp.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse().ok());
            self.wait.store(after.unwrap_or(0), Ordering::Relaxed)
        }
        match status {
            200..=299 => resp
                .bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|_| "Incomplete response"),
            400 => {
                let text = resp.text().await.unwrap_or_default();
                if text.contains("DEVICE_DOES_NOT_SUPPORT_COMMAND") {
                    Err("Volume is controlled on the device")
                } else {
                    Err("Connect request failed")
                }
            }
            401 => {
                let _ = self.session.refresh_after_unauthorized(&token).await;
                Err("Refreshing session")
            }
            403 => Err("Connect access denied"),
            429 => Err("Rate limited"),
            _ => Err("Connect request failed"),
        }
    }

    async fn send_command(&self, target: &str, cmd: &Value) -> Result<()> {
        let body = json!({
            "command": cmd,
            "connection_type": "CONNECT",
            "intent_id": Uuid::new_v4().to_string(),
        });
        self.json_request(
            reqwest::Method::POST,
            &format!("player/command/from/{}/to/{}", self.id, target),
            &body,
        )
        .await
        .map(|_| ())
    }

    async fn transfer(&self, from: &str, to: &str, paused: bool) -> Result<()> {
        let body = json!({
            "transfer_options": {
                "restore_paused": if paused { "pause" } else { "resume" },
                "restore_position": "extrapolate",
            }
        });
        self.json_request(
            reqwest::Method::POST,
            &format!("connect/transfer/from/{}/to/{}", from, to),
            &body,
        )
        .await
        .map(|_| ())
    }

    async fn set_volume(&self, target: &str, raw: u32) -> Result<()> {
        let body = json!({
            "volume": raw.min(65535),
            "connection_type": "CONNECT",
        });
        self.json_request(
            reqwest::Method::PUT,
            &format!("connect/volume/from/{}/to/{}", self.id, target),
            &body,
        )
        .await
        .map(|_| ())
    }
}

fn initial(id: &str, volume: f32) -> PutStateRequest {
    PutStateRequest {
        member_type: MemberType::CONNECT_STATE.into(),
        put_state_reason: PutStateReason::NEW_CONNECTION.into(),
        client_side_timestamp: timestamp(),
        message_id: 1,
        device: MessageField::some(Device {
            device_info: MessageField::some(device(id, volume)),
            player_state: MessageField::some(RemoteState::new()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

enum Request {
    Refresh,
    Command {
        target: String,
        command: Value,
    },
    AbSeek {
        key: AbKey,
        ms: u64,
        queued: Instant,
        valid: Arc<std::sync::atomic::AtomicBool>,
        completion: mpsc::Sender<Option<u64>>,
    },
    Transfer {
        from: String,
        to: String,
        paused: bool,
    },
    Volume {
        target: String,
        raw: u32,
    },
}

pub struct Receiver {
    enabled: watch::Sender<bool>,
    private: Arc<AtomicBool>,
    commands: tokio::sync::mpsc::UnboundedSender<Request>,
    state: watch::Receiver<ConnectState>,
    /// Whether the last play is on its way to Spotify.
    reported: watch::Receiver<bool>,
    seen: bool,
}

fn set_status(tx: &watch::Sender<ConnectState>, status: &str) {
    if tx.borrow().status != status {
        tx.send_modify(|s| s.status = status.into());
    }
}

fn set_error(tx: &watch::Sender<ConnectState>, error: &str) {
    tx.send_modify(|s| {
        s.error_seq = s.error_seq.wrapping_add(1);
        s.error = Some(error.into());
    });
}

fn publish_cluster(
    tx: &watch::Sender<ConnectState>,
    cluster: &Cluster,
    local_id: &str,
    status: Option<&str>,
) -> bool {
    let view = cluster_view(cluster, local_id);
    let remote = view.active_is_remote(local_id);
    tx.send_modify(|s| {
        s.connected = true;
        s.enabled = true;
        if let Some(status) = status {
            s.status = status.into();
        }
        s.cluster = Some(view);
        s.revision = s.revision.wrapping_add(1);
    });
    remote
}

fn optimistic_command(tx: &watch::Sender<ConnectState>, target: &str, cmd: &Value) {
    let endpoint = cmd["endpoint"].as_str().unwrap_or_default();
    let now = timestamp();
    tx.send_modify(|s| {
        let Some(cluster) = s.cluster.as_mut() else {
            return;
        };
        if cluster.active_device_id != target {
            return;
        }
        let p = &mut cluster.player;
        match endpoint {
            "pause" | "resume" => {
                let pos = p.position_at(now);
                p.position_ms = pos.min(i64::MAX as u64) as i64;
                p.timestamp_ms = now as i64;
                let paused = endpoint == "pause";
                p.is_paused = paused;
                p.is_playing = !paused;
            }
            "seek_to" => {
                if let Some(ms) = cmd["value"].as_u64().or_else(|| cmd["position"].as_u64()) {
                    p.position_ms = p.limit_position(ms) as i64;
                    p.timestamp_ms = now as i64;
                }
            }
            "set_shuffling_context" => {
                if let Some(v) = cmd["value"].as_bool() {
                    p.shuffle = v;
                }
            }
            "set_repeating_context" => {
                if let Some(v) = cmd["value"].as_bool() {
                    p.repeat_context = v;
                }
            }
            "set_repeating_track" => {
                if let Some(v) = cmd["value"].as_bool() {
                    p.repeat_track = v;
                }
            }
            _ => {
                return;
            }
        }
        s.revision = s.revision.wrapping_add(1);
    });
}

fn optimistic_volume(tx: &watch::Sender<ConnectState>, target: &str, raw: u32) {
    tx.send_modify(|s| {
        let changed = s
            .cluster
            .as_mut()
            .and_then(|c| c.devices.iter_mut().find(|d| d.id == target))
            .map(|device| {
                device.volume_raw = raw.min(65535);
            })
            .is_some();
        if changed {
            s.revision = s.revision.wrapping_add(1);
        }
    });
}

impl Receiver {
    pub fn spawn(
        session: AuthSession,
        jobs: Jobs,
        player: Player,
        id: String,
        on: bool,
        private: bool,
    ) -> Self {
        Self::spawn_after(session, jobs, player, id, on, private, Duration::ZERO)
    }

    /// Like `spawn`, but waits `delay` before opening the Connect connection so
    /// app startup isn't competing with the first screens' requests.
    pub fn spawn_after(
        session: AuthSession,
        jobs: Jobs,
        player: Player,
        id: String,
        on: bool,
        private: bool,
        delay: Duration,
    ) -> Self {
        let (enabled, mut flag) = watch::channel(on);
        let (idle, reported) = watch::channel(!on);
        tokio::spawn(event_sender::run(session.clone(), player.clone(), id.clone(), enabled.subscribe(), idle));
        let private = Arc::new(AtomicBool::new(private));
        let shared = private.clone();
        let initial = ConnectState {
            local_id: id.clone(),
            enabled: on,
            status: if on { "Connecting…" } else { "Off" }.into(),
            ..Default::default()
        };
        let (tx, state) = watch::channel(initial);
        let (commands, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
        tokio::spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            loop {
                if !*flag.borrow() {
                    tx.send_modify(|s| {
                        s.enabled = false;
                        s.connected = false;
                        s.status = "Off".into();
                        s.cluster = None;
                    });
                    if flag.changed().await.is_err() {
                        break;
                    }
                    continue;
                }
                let mut delay = 1;
                let mut publisher = state::Publisher::new(&id, player.snapshot());
                publisher.private = shared.clone();
                while *flag.borrow() {
                    tx.send_modify(|s| {
                        s.enabled = true;
                        s.connected = false;
                        s.status = "Connecting…".into();
                    });
                    let opened = tokio::select! {
                        biased;
                        _ = flag.changed() => break,
                        r = timeout(Duration::from_secs(15), Link::open(&session, &id)) => r.unwrap_or(Err("Connection timed out")),
                    };
                    let err = match opened {
                        Err(e) => e,
                        Ok(mut link) => {
                            let start = Instant::now();
                            while cmd_rx.try_recv().is_ok() {}
                            let result = tokio::select! {
                                biased;
                                _ = flag.changed() => None,
                                r = link.listen(&jobs, &player, &tx, &mut publisher, &mut cmd_rx) => Some(r),
                            };
                            let Some(result) = result else {
                                diagnostic("Disabled", 0);
                                let _ = timeout(Duration::from_secs(3), link.close()).await;
                                break;
                            };
                            if start.elapsed().as_secs() > 30 {
                                delay = 1;
                            }
                            result.err().unwrap_or("Disconnected")
                        }
                    };
                    if !*flag.borrow() {
                        break;
                    }
                    tx.send_modify(|s| {
                        s.connected = false;
                        s.status = err.into();
                    });
                    if matches!(err, "Rate limited" | "Connect access denied") {
                        delay = 120;
                    }
                    diagnostic(err, delay);
                    let wait = tokio::time::sleep(Duration::from_secs(delay));
                    tokio::pin!(wait);
                    let mut wake_retry = false;
                    loop {
                        tokio::select! {
                            _ = flag.changed() => break,
                            Some(req) = cmd_rx.recv() => {
                                if matches!(req, Request::Refresh) {
                                    wake_retry = true;
                                    break;
                                }
                            }
                            _ = &mut wait => {
                                delay = (delay * 2).min(15);
                                break;
                            }
                        }
                    }
                    if wake_retry {
                        delay = 1;
                        continue;
                    }
                }
            }
        });
        Self {
            enabled,
            private,
            commands,
            state,
            reported,
            seen: false,
        }
    }

    pub fn enable(&self, on: bool) {
        self.enabled.send_replace(on);
    }
    /// The next state sent to Spotify carries the change, a moment later.
    pub fn set_private(&self, on: bool) {
        self.private.store(on, Ordering::Relaxed);
    }
    pub fn close(&self) {
        if !*self.enabled.borrow() {
            return;
        }
        self.enabled.send_replace(false);
        let start = Instant::now();
        loop {
            let (off, reported) = (self.state.borrow().status == "Off", *self.reported.borrow());
            // The song that played last gets a little longer to be counted.
            if off && reported || start.elapsed() > Duration::from_millis(if reported { 700 } else { 1500 }) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    pub fn status(&self) -> String {
        self.state.borrow().status.clone()
    }
    pub fn snapshot(&self) -> ConnectState {
        self.state.borrow().clone()
    }
    pub fn changed(&mut self) -> Option<ConnectState> {
        if self.seen && !self.state.has_changed().unwrap_or(false) {
            return None;
        }
        self.seen = true;
        Some(self.state.borrow_and_update().clone())
    }
    fn command(&self, target: &str, command: Value) {
        if target.is_empty() {
            return;
        }
        let _ = self.commands.send(Request::Command {
            target: target.into(),
            command,
        });
    }
    pub fn refresh(&self) {
        let _ = self.commands.send(Request::Refresh);
    }
    pub fn set_paused(&self, target: &str, paused: bool) {
        self.command(
            target,
            json!({"endpoint": if paused { "pause" } else { "resume" }}),
        );
    }
    pub fn seek(&self, target: &str, ms: u64) {
        self.command(
            target,
            json!({"endpoint": "seek_to", "value": ms, "position": ms}),
        );
    }
    pub(crate) fn seek_ab(&self, key: AbKey, ms: u64) -> ab_repeat::SeekReceipt {
        let (tx, rx) = mpsc::channel();
        let valid = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let _ = self.commands.send(Request::AbSeek {
            key, ms, queued: Instant::now(), valid: valid.clone(), completion: tx,
        });
        ab_repeat::SeekReceipt { completion: rx, valid }
    }
    pub fn skip(&self, target: &str, step: i8) {
        self.command(
            target,
            json!({"endpoint": if step < 0 { "skip_prev" } else { "skip_next" }}),
        );
    }
    pub fn set_shuffle(&self, target: &str, on: bool) {
        self.command(
            target,
            json!({"endpoint": "set_shuffling_context", "value": on}),
        );
    }
    pub fn set_repeat(&self, target: &str, track: bool, context: bool) {
        self.command(
            target,
            json!({"endpoint": "set_repeating_track", "value": track}),
        );
        self.command(
            target,
            json!({"endpoint": "set_repeating_context", "value": context}),
        );
    }
    pub fn queue(&self, target: &str, uri: &str, next: bool) {
        self.command(
            target,
            json!({
                "endpoint": if next { "play_as_next_in_queue" } else { "add_to_queue" },
                "track": { "uri": uri }
            }),
        );
    }
    pub fn transfer(&self, from: &str, to: &str, paused: bool) {
        if from.is_empty() || to.is_empty() || from == to {
            return;
        }
        let _ = self.commands.send(Request::Transfer {
            from: from.into(),
            to: to.into(),
            paused,
        });
    }
    pub fn set_volume(&self, target: &str, volume: f32) {
        if target.is_empty() {
            return;
        }
        let raw = (volume.clamp(0., 1.) * 65535.).round() as u32;
        let _ = self.commands.send(Request::Volume {
            target: target.into(),
            raw,
        });
    }
}

fn command(v: &Value) -> Option<Value> {
    if let Some(data) = v["payload"].get("compressed") {
        serde_json::from_slice(&payload(data)?).ok()
    } else {
        v["payload"].as_object().map(|_| v["payload"].clone())
    }
}

impl Link {
    async fn send(&mut self, value: Value) -> Result<()> {
        timeout(
            Duration::from_secs(5),
            self.socket.send(Frame::text(value.to_string())),
        )
        .await
        .map_err(|_| "Send timed out")?
        .map_err(|_| "Disconnected")
    }

    async fn listen(
        &mut self,
        jobs: &Jobs,
        player: &Player,
        view: &watch::Sender<ConnectState>,
        state: &mut state::Publisher,
        commands_rx: &mut tokio::sync::mpsc::UnboundedReceiver<Request>,
    ) -> Result<()> {
        let id = self.client.id.clone();
        let cluster = self.put(&state.registration(player.snapshot().volume)).await?;
        if cluster.device.get(&id).is_none_or(|d| d.is_offline) {
            return Err("Device registration failed");
        }
        diagnostic("Registered", 0);
        if state.registered(&cluster) {
            diagnostic("Handoff during reconnect", 0);
            player.send(PlayerCommand::SetPaused(true));
        }
        let mut remote_active = publish_cluster(
            view,
            &cluster,
            &id,
            Some(tr("Ready · Select Rustify in Spotify on your phone")),
        );
        let (wire_tx, wire_rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
        let worker = self.client.clone();
        tokio::spawn(work(wire_rx, worker, view.clone()));
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_check = Instant::now();
        let mut last_refresh = Instant::now();
        let mut ping = None::<Instant>;
        let mut last_state = None;
        let mut last_key = String::new();
        loop {
            let v = tokio::select! {
                _ = heartbeat.tick() => {
                    if ping.is_some() { return Err("Dealer heartbeat timed out"); }
                    self.send(json!({"type":"ping"})).await?;
                    ping = Some(Instant::now());
                    continue;
                }
                Some(req) = commands_rx.recv() => {
                    let _ = wire_tx.send(req);
                    continue;
                }
                _ = tick.tick() => {
                    if ping.is_some_and(|p| p.elapsed() > Duration::from_secs(10)) {
                        return Err("Dealer heartbeat timed out");
                    }
                    let snapshot = player.snapshot();
                    if state.update(snapshot) {
                        if state.request.put_state_reason.enum_value_or_default() == PutStateReason::BECAME_INACTIVE {
                            self.client.request(reqwest::Method::PUT, &format!("devices/{}/inactive?notify=false",id), vec![]).await?;
                        } else {
                            let cluster = self.put(&state.request).await?;
                            remote_active = publish_cluster(view, &cluster, &id, None);
                            if state.observe(&cluster) {
                                diagnostic("Handoff after state update", 0);
                                player.send(PlayerCommand::SetPaused(true));
                            }
                        }
                        last_check = Instant::now();
                        last_refresh = Instant::now();
                        let current = (state.request.is_active, state.request.device.player_state.is_paused);
                        if last_state != Some(current) {
                            diagnostic(match current {
                                (false, _) => "Inactive",
                                (true, true) => "Paused",
                                (true, false) => "Playing",
                            }, 0);
                            last_state = Some(current);
                        }
                        set_status(view, if state.request.is_active {
                            tr("Connected · Control Rustify from Spotify")
                        } else { tr("Ready · Select Rustify in Spotify on your phone") });
                    } else {
                        if state.request.is_active && state.request.device.player_state.is_paused
                            && last_check.elapsed() >= Duration::from_secs(60) {
                            last_check = Instant::now();
                            let cluster = match self.cluster().await {
                                Ok(c) => c,
                                Err(e) => {
                                    diagnostic(e, 0);
                                    continue;
                                }
                            };
                            remote_active = publish_cluster(view, &cluster, &id, None);
                            if state.observe(&cluster) {
                                diagnostic("Handoff on pause", 0);
                                player.send(PlayerCommand::SetPaused(true));
                            }
                            if cluster.device.get(&id).is_none_or(|d| d.is_offline) {
                                return Err("Device missing on pause");
                            }
                        }
                        let every = if remote_active {
                            Duration::from_secs(3)
                        } else {
                            Duration::from_secs(15)
                        };
                        if last_refresh.elapsed() >= every {
                            last_refresh = Instant::now();
                            if let Ok(cluster) = self.cluster().await {
                                remote_active = publish_cluster(view, &cluster, &id, None);
                                if state.observe(&cluster) {
                                    diagnostic("Handoff on refresh", 0);
                                    player.send(PlayerCommand::SetPaused(true));
                                }
                            }
                        }
                    }
                    continue;
                }
                r = receive(&mut self.socket) => r?,
            };
            match v["type"].as_str() {
                Some("pong") => ping = None,
                Some("ping") => self.send(json!({"type":"pong"})).await?,
                Some("message") => {
                    let Some(uri) = v["uri"]
                        .as_str()
                        .and_then(|u| u.strip_prefix("hm://connect-state/v1/"))
                    else {
                        continue;
                    };
                    let Some(bytes) = payload(&v["payloads"][0]) else {
                        continue;
                    };
                    if uri == "cluster" {
                        if let Ok(update) = ClusterUpdate::parse_from_bytes(&bytes) {
                            remote_active = publish_cluster(view, &update.cluster, &id, None);
                            if state.observe(&update.cluster) {
                                diagnostic("Handoff to another device", 0);
                                player.send(PlayerCommand::SetPaused(true));
                            }
                        }
                    } else if uri == "connect/volume" {
                        if let Ok(cmd) = SetVolumeCommand::parse_from_bytes(&bytes) {
                            // The state volume follows Connect (and reaches Glass's volume
                            // rail); rustify-audio keeps iOS output at full scale, where the
                            // phone's hardware volume is the real level.
                            player.set_volume(cmd.volume.clamp(0, 65535) as f32 / 65535.);
                            state.acknowledge(
                                cmd.sent_by_device_id,
                                cmd.command_options.message_id as u32,
                            );
                        }
                    }
                }
                Some("request") => {
                    let Some(key) = v["key"].as_str().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let mut success =
                        key == last_key || v["message_ident"] == "hm://connect-state/v1/ping";
                    if !success && v["message_ident"] == "hm://connect-state/v1/player/command" {
                        if let Some(body) = command(&v) {
                            let cmd = &body["command"];
                            let start =
                                matches!(cmd["endpoint"].as_str(), Some("transfer" | "play"));
                            let cluster = view.borrow().cluster.clone();
                            let began = Instant::now();
                            if (start || (state.request.is_active && !state.yielding))
                                && timeout(
                                    Duration::from_secs(8),
                                    commands::apply(cmd, jobs, player, cluster.as_ref()),
                                )
                                .await
                                .ok()
                                .flatten()
                                .is_some()
                            {
                                state.acknowledge(
                                    body["sent_by_device_id"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .into(),
                                    body["message_id"].as_u64().unwrap_or_default() as u32,
                                );
                                if start {
                                    state.activate();
                                }
                                last_key = key.into();
                                success = true;
                            }
                            if start || !success {
                                let event = format!("{} {}", if success { "Command" } else { "Refused" }, commands::shape(cmd));
                                diagnostic(&event, began.elapsed().as_millis() as u64);
                            }
                        }
                    }
                    self.send(json!({"type":"reply","key":key,"payload":{"success":success}}))
                        .await?;
                }
                _ => {}
            }
        }
    }
}

/// Who the requests go to. The tests have one of their own.
trait Wire: Send + Sync {
    fn volume(&self, target: &str, raw: u32) -> impl Future<Output = Result<()>> + Send;
    /// How long Spotify asked to wait with the last refusal.
    fn wait(&self) -> Option<Duration>;
    fn other(&self, req: Request, view: &watch::Sender<ConnectState>) -> impl Future<Output = ()> + Send;
}
impl Wire for Client {
    fn volume(&self, target: &str, raw: u32) -> impl Future<Output = Result<()>> + Send {
        self.set_volume(target, raw)
    }
    fn wait(&self) -> Option<Duration> {
        Some(self.wait.swap(0, Ordering::Relaxed)).filter(|s| *s > 0).map(Duration::from_secs)
    }
    fn other(&self, req: Request, view: &watch::Sender<ConnectState>) -> impl Future<Output = ()> + Send {
        handle_request(req, self, view)
    }
}

/// Sends what is asked for, one after the other. A volume waits until nothing else does, so of many
/// only the last one is sent.
async fn work(mut asked: tokio::sync::mpsc::UnboundedReceiver<Request>, wire: impl Wire, view: watch::Sender<ConnectState>) {
    let mut pace = pace::Pace::new();
    loop {
        let req = match pace.due() {
            Some(at) => tokio::select! {
                biased;
                req = asked.recv() => req,
                _ = tokio::time::sleep_until(at) => {
                    if let Some(value) = pace.take() {
                        send_volume(value, &mut pace, &wire, &view).await
                    }
                    continue;
                }
            },
            None => asked.recv().await,
        };
        match req {
            Some(Request::Volume { target, raw }) => {
                optimistic_volume(&view, &target, raw);
                pace.set(target, raw)
            }
            Some(req) => wire.other(req, &view).await,
            None => break,
        }
    }
}

async fn send_volume(value: (String, u32), pace: &mut pace::Pace, wire: &impl Wire, view: &watch::Sender<ConnectState>) {
    match wire.volume(&value.0, value.1).await {
        Err("Rate limited") => {
            if pace.refused(tokio::time::Instant::now(), value, wire.wait()) {
                set_error(view, "Rate limited")
            }
        }
        result => {
            pace.sent(tokio::time::Instant::now());
            match result {
                Ok(()) | Err("Volume is controlled on the device") => {}
                Err(e) => set_error(view, e),
            }
        }
    }
}

async fn handle_request(req: Request, client: &Client, view: &watch::Sender<ConnectState>) {
    match req {
        Request::Refresh => match client.cluster().await {
            Ok(cluster) => {
                publish_cluster(view, &cluster, &client.id, None);
            }
            Err(e) => set_error(view, e),
        },
        Request::Command { target, command } => {
            match client.send_command(&target, &command).await {
                Ok(()) => optimistic_command(view, &target, &command),
                Err(e) => set_error(view, e),
            }
        }
        Request::AbSeek { key, ms, queued, valid, completion } => {
            // Use the existing seek command only after rechecking the currently
            // published playback occurrence and permission. Queued stale seeks
            // are discarded without dispatch; in-flight seeks cannot be recalled.
            let still_current = || valid.load(std::sync::atomic::Ordering::Acquire)
                && AbKey::current(&view.borrow(), &key.device).as_ref() == Some(&key);
            let mut ack = None;
            if queued.elapsed() < ab_repeat::SEEK_TIMEOUT && still_current() {
                let command = json!({"endpoint": "seek_to", "value": ms, "position": ms});
                match timeout(ab_repeat::SEEK_TIMEOUT.saturating_sub(queued.elapsed()), client.send_command(&key.device, &command)).await {
                    Ok(Ok(())) if still_current() => {
                        optimistic_command(view, &key.device, &command);
                        ack = Some(view.borrow().revision);
                    }
                    Ok(Err(e)) => set_error(view, e),
                    _ => {}
                }
            }
            let _ = completion.send(ack);
        }
        Request::Transfer { from, to, paused } => match client.transfer(&from, &to, paused).await {
            Ok(()) => {
                if let Ok(cluster) = client.cluster().await {
                    publish_cluster(view, &cluster, &client.id, None);
                }
            }
            Err(e) => set_error(view, e),
        },
        // Has a pace of its own.
        Request::Volume { .. } => {}
    }
}
