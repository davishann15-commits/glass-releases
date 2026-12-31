//! Playback reporting so Spotify sees listening history, stats and presence.
use super::*;
use ring::digest::{digest, SHA1_FOR_LEGACY_USE_ONLY};
use rustify_core::user_data::data_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const URL: &str = "https://spclient.wg.spotify.com/gabo-receiver-service/v3/events/";
const PRESENCE: &str = "https://spclient.wg.spotify.com/presence2/publish/user/";
const RESUME: &str =
    "https://spclient.wg.spotify.com/herodotus/spotify.resumption.v1.ResumePointRevisionService/CreateResumePointRevision";
const CLIENT_ID: [u8; 16] = [
    0x65, 0xb7, 0x08, 0x07, 0x3f, 0xc0, 0x48, 0x0e, 0xa9, 0x2a, 0x07, 0x72, 0x33, 0xca, 0x87, 0xbd,
];
const APP_ID: [u8; 16] = [
    0x4c, 0x26, 0x9c, 0xe7, 0xad, 0xd4, 0x77, 0x76, 0xa4, 0x1a, 0xf1, 0x4c, 0xf6, 0x8d, 0x9c, 0xac,
];

/// How long to wait before a play is sent again.
const RETRY: [Duration; 4] = [Duration::from_secs(2), Duration::from_secs(15), Duration::from_secs(60), Duration::from_secs(300)];

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    installation_id: String,
    sequence: u64,
}

#[derive(Clone)]
pub struct Sender {
    session: AuthSession,
    http: reqwest::Client,
    device_id: String,
    install: [u8; 16],
    saved: Arc<Mutex<Saved>>,
}

pub struct PlayReport {
    pub track_uri: String,
    pub context_uri: String,
    pub context_index: u32,
    pub shuffle: bool,
    pub start_ms: u64,
    pub end_ms: u64,
    pub duration_ms: u64,
}

/// Longer gaps between two looks at the player are not heard, as when the computer sleeps.
const MAX_TICK: Duration = Duration::from_secs(2);

struct Playing {
    track_uri: String,
    context_uri: String,
    /// The start of the song and how often one had finished by then, which are new for each play.
    play: (u64, u64),
    context_index: u32,
    shuffle: bool,
    listened_ms: u64,
    duration_ms: u64,
    last_tick: Instant,
    was_playing: bool,
    /// When it was last heard.
    heard_ms: u64,
}

impl Playing {
    fn report(self) -> Option<PlayReport> {
        should_report(self.listened_ms, self.duration_ms).then(|| PlayReport {
            track_uri: self.track_uri,
            context_uri: self.context_uri,
            context_index: self.context_index,
            shuffle: self.shuffle,
            start_ms: self.heard_ms.saturating_sub(self.listened_ms),
            end_ms: self.heard_ms,
            duration_ms: self.listened_ms,
        })
    }
}

pub struct PlayTracker {
    current: Option<Playing>,
}

impl PlayTracker {
    pub fn new() -> Self {
        Self { current: None }
    }

    /// Counts what was heard since the last look, and returns the play that is over by now.
    pub fn observe(&mut self, s: &PlayerState, now: Instant, wall_ms: u64) -> Option<PlayReport> {
        let uri = s.now_playing.as_ref().map(|t| t.uri.as_str()).filter(|u| reportable(u));
        let play = (s.playback_generation, s.finished_serial);
        let playing = s.is_playing() && !s.audio_loading;
        if let Some(cur) = &mut self.current {
            if cur.was_playing {
                let elapsed = now.saturating_duration_since(cur.last_tick).min(MAX_TICK);
                cur.listened_ms += elapsed.as_millis() as u64;
                cur.heard_ms = wall_ms;
            }
            cur.last_tick = now;
            // Its place in the list may change while it plays, and is no new play.
            if uri == Some(&cur.track_uri) && cur.play == play {
                cur.duration_ms = s.duration_ms;
                cur.shuffle = s.shuffle;
                cur.was_playing = playing;
                return None;
            }
        }
        let over = self.finish();
        self.current = uri.map(|uri| Playing {
            track_uri: uri.into(),
            context_uri: Some(s.context_uri.as_str())
                .filter(|c| c.starts_with("spotify:") && !c.starts_with("spotify:local"))
                .unwrap_or(uri)
                .into(),
            play,
            context_index: s.context_index as u32,
            shuffle: s.shuffle,
            listened_ms: 0,
            duration_ms: s.duration_ms,
            last_tick: now,
            was_playing: playing,
            heard_ms: wall_ms,
        });
        over
    }

    /// The play so far, as nothing more is heard of it.
    pub fn finish(&mut self) -> Option<PlayReport> {
        self.current.take()?.report()
    }
}

/// Reports what is played while Connect is on. It does not need the connection to other devices, which
/// may be lost in the middle of a song. `idle` is false until the last play is on its way to Spotify.
pub async fn run(session: AuthSession, player: Player, id: String, mut on: watch::Receiver<bool>, idle: watch::Sender<bool>) {
    loop {
        if on.wait_for(|on| *on).await.is_err() {
            return;
        }
        idle.send_replace(false);
        let sender = http_client().ok().map(|http| Sender::new(&session, http, &id));
        let last = follow(|| player.snapshot(), &mut on, |report| {
            if let Some(sender) = &sender {
                sender.report(report)
            }
        })
        .await;
        if let (Some(report), Some(sender)) = (last, &sender) {
            let _ = timeout(Duration::from_secs(3), sender.send(report)).await;
        }
        idle.send_replace(true);
        // Nobody is left who could turn it off.
        if on.has_changed().is_err() {
            return;
        }
    }
}

/// Hands over each play when it ends, until `on` is false. The last one is returned.
async fn follow(state: impl Fn() -> Arc<PlayerState>, on: &mut watch::Receiver<bool>, mut out: impl FnMut(PlayReport)) -> Option<PlayReport> {
    let mut tracker = PlayTracker::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let stop = tokio::select! {
            _ = on.wait_for(|on| !*on) => true,
            _ = tick.tick() => false,
        };
        if let Some(report) = tracker.observe(&state(), Instant::now(), timestamp()) {
            out(report)
        }
        if stop {
            return tracker.finish();
        }
    }
}

fn reportable(uri: &str) -> bool {
    uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:")
}

fn should_report(listened_ms: u64, duration_ms: u64) -> bool {
    listened_ms >= 30_000 || (duration_ms > 0 && listened_ms.saturating_mul(2) >= duration_ms)
}

impl Sender {
    pub fn new(session: &AuthSession, http: reqwest::Client, device_id: &str) -> Self {
        let path = data_dir().join("event_sender.json");
        let mut saved = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Saved>(&b).ok())
            .unwrap_or_default();
        let mut install = decode_hex16(&saved.installation_id);
        if install.is_none() {
            let bytes = Uuid::new_v4().into_bytes();
            let mut id = [0u8; 16];
            id.copy_from_slice(&bytes);
            install = Some(id);
            saved.installation_id = hex(&id);
        }
        if saved.sequence == 0 {
            saved.sequence = 1;
        }
        let install = install.unwrap();
        let _ = fs::write(&path, serde_json::to_vec(&saved).unwrap_or_default());
        Self {
            session: session.clone(),
            http,
            device_id: device_id.into(),
            install,
            saved: Arc::new(Mutex::new(saved)),
        }
    }

    pub fn report(&self, report: PlayReport) {
        let sender = self.clone();
        tokio::spawn(async move { sender.send(report).await });
    }

    async fn send(&self, report: PlayReport) {
        let Some(username) = self.session.username().filter(|u| !u.is_empty()) else {
            return;
        };
        let Some(token) = self.token().await else {
            return;
        };
        let (seq1, seq2) = {
            let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
            let seq1 = saved.sequence.max(1);
            saved.sequence = seq1.wrapping_add(1).max(1);
            let seq2 = saved.sequence;
            saved.sequence = seq2.wrapping_add(1).max(1);
            let path = data_dir().join("event_sender.json");
            let _ = fs::write(&path, serde_json::to_vec(&*saved).unwrap_or_default());
            (seq1, seq2)
        };
        let mut seq_input = Vec::with_capacity(self.install.len() + 1 + username.len());
        seq_input.extend_from_slice(&self.install);
        seq_input.push(b'_');
        seq_input.extend_from_slice(username.as_bytes());
        let sequence_id = digest(&SHA1_FOR_LEGACY_USE_ONLY, &seq_input);
        let mut playback_id = [0u8; 16];
        let mut stream_id = [0u8; 16];
        let mut trace_id = [0u8; 16];
        playback_id.copy_from_slice(&Uuid::new_v4().into_bytes());
        stream_id.copy_from_slice(&Uuid::new_v4().into_bytes());
        trace_id.copy_from_slice(&Uuid::new_v4().into_bytes());
        let mut body = Vec::new();
        let segment = event_body(
            "RawCoreStreamSegment",
            &core_data(
                &report,
                &self.device_id,
                &playback_id,
                &stream_id,
                &trace_id,
            ),
            &report,
            &self.install,
            sequence_id.as_ref(),
            seq1,
        );
        put_bytes(&mut body, 1, &segment);
        let stream = event_body(
            "RawCoreStream",
            &stream_data(
                &report,
                &self.device_id,
                &playback_id,
                &stream_id,
                &trace_id,
            ),
            &report,
            &self.install,
            sequence_id.as_ref(),
            seq2,
        );
        put_bytes(&mut body, 1, &stream);
        let presence = presence_body(&report);
        let presence_url = format!("{PRESENCE}{username}");
        let resume = resume_body(&report);
        let history = self.history(token.clone(), body);
        let social = self
            .http
            .put(presence_url)
            .bearer_auth(&token)
            .header("Content-Type", "application/x-protobuf")
            .body(presence)
            .send();
        let revision = self
            .http
            .post(RESUME)
            .bearer_auth(&token)
            .header("Content-Type", "application/x-protobuf")
            .header("Accept", "application/x-protobuf")
            .body(resume)
            .send();
        let (history, social, revision) = tokio::join!(history, social, revision);
        report_http("History HTTP", &history);
        report_http("Presence HTTP", &social);
        report_http("Resume HTTP", &revision);
    }

    /// Waits a while for a token when there is no connection.
    async fn token(&self) -> Option<String> {
        for wait in RETRY {
            if let Ok(token) = self.session.token().await {
                return Some(token);
            }
            tokio::time::sleep(wait).await;
        }
        self.session.token().await.ok()
    }

    /// Sends the play again when Spotify has not taken it. After a timeout it may have, and it must not
    /// count twice.
    async fn history(&self, mut token: String, body: Vec<u8>) -> reqwest::Result<reqwest::Response> {
        let mut waits = RETRY.into_iter();
        loop {
            let result = self
                .http
                .post(URL)
                .bearer_auth(&token)
                .header("Content-Type", "application/x-protobuf")
                .header("Accept", "application/x-protobuf")
                .body(body.clone())
                .send()
                .await;
            let again = match &result {
                Ok(r) => matches!(r.status().as_u16(), 401 | 429 | 503),
                Err(e) => e.is_connect(),
            };
            let Some(wait) = waits.next().filter(|_| again) else {
                return result;
            };
            if result.is_ok_and(|r| r.status().as_u16() == 401) {
                let _ = self.session.refresh_after_unauthorized(&token).await;
            }
            tokio::time::sleep(wait).await;
            if let Ok(new) = self.session.token().await {
                token = new
            }
        }
    }
}

fn report_http(event: &'static str, result: &reqwest::Result<reqwest::Response>) {
    match result {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => {
            #[cfg(not(test))]
            super::diagnostic(event, r.status().as_u16() as u64);
            #[cfg(test)]
            let _ = (event, r);
        }
        Err(_) => {
            #[cfg(not(test))]
            super::diagnostic(event, 0);
            #[cfg(test)]
            let _ = event;
        }
    }
}

fn event_body(
    name: &str,
    data: &[u8],
    r: &PlayReport,
    install: &[u8; 16],
    sequence_id: &[u8],
    sequence: u64,
) -> Vec<u8> {
    let mut env = Vec::new();
    put_str(&mut env, 2, name);
    ctx(&mut env, "message", data);
    let mut client = Vec::new();
    put_bytes(&mut client, 1, &CLIENT_ID);
    ctx(&mut env, "context_client_id", &client);
    let mut inst = Vec::new();
    put_bytes(&mut inst, 1, install);
    ctx(&mut env, "context_installation_id", &inst);
    ctx(&mut env, "context_application_desktop", &app_desktop());
    ctx(&mut env, "context_device_desktop", &device_desktop());
    let mut clock = Vec::new();
    put_varint_field(&mut clock, 1, 312);
    put_varint_field(&mut clock, 2, 470_130_752);
    ctx(&mut env, "context_monotonic_clock", &clock);
    let mut sdk = Vec::new();
    put_str(
        &mut sdk,
        1,
        "0.9.4-rl-essopt-loginsend-onlinesend-bcdsend-heartbeat300.0s/30.0s-modern-payload125kB-batch100",
    );
    put_str(&mut sdk, 2, "cpp");
    ctx(&mut env, "context_sdk", &sdk);
    ctx(&mut env, "context_client_context_id", &[]);
    let mut time = Vec::new();
    put_varint_field(&mut time, 1, r.end_ms);
    ctx(&mut env, "context_time", &time);
    put_bytes(&mut env, 4, sequence_id);
    put_varint_field(&mut env, 5, sequence);
    env
}

fn presence_body(r: &PlayReport) -> Vec<u8> {
    let mut track = Vec::new();
    put_str(&mut track, 1, &r.track_uri);
    put_str(&mut track, 2, &r.context_uri);
    put_varint_field(&mut track, 5, r.context_index as u64);
    let mut state = Vec::new();
    put_bytes(&mut state, 6, &track);
    state
}

fn resume_body(r: &PlayReport) -> Vec<u8> {
    let mut snapshot = Vec::new();
    put_str(&mut snapshot, 6, &r.track_uri);
    let mut revision = Vec::new();
    put_bytes(&mut revision, 2, &snapshot);
    let mut created = Vec::new();
    put_varint_field(&mut created, 1, r.end_ms / 1000);
    put_varint_field(&mut created, 2, (r.end_ms % 1000) * 1_000_000);
    put_bytes(&mut revision, 3, &created);
    let mut body = Vec::new();
    put_str(&mut body, 2, "spotify:list:play-history:v1");
    put_bytes(&mut body, 4, &revision);
    body
}

fn app_desktop() -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, 1, rustify_core::client::SPOTIFY_DESKTOP_VERSION);
    put_varint_field(&mut v, 2, 0);
    put_bytes(&mut v, 3, &APP_ID);
    v
}

fn device_desktop() -> Vec<u8> {
    let mut v = Vec::new();
    put_str(
        &mut v,
        1,
        if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        },
    );
    put_str(&mut v, 2, super::device_name());
    put_str(&mut v, 3, "PC");
    put_str(&mut v, 4, "");
    put_str(&mut v, 5, "");
    v
}

fn core_data(
    r: &PlayReport,
    device_id: &str,
    playback_id: &[u8; 16],
    stream_id: &[u8; 16],
    trace_id: &[u8; 16],
) -> Vec<u8> {
    let dur = r.duration_ms.max(1);
    let start = r.start_ms;
    let end = r.end_ms;
    let mut d = Vec::new();
    put_bytes(&mut d, 1, playback_id);
    put_varint_field(&mut d, 2, 0);
    put_varint_field(&mut d, 3, dur);
    put_varint_field(&mut d, 4, dur);
    put_str(&mut d, 5, "fwdbtn");
    put_str(&mut d, 6, "fwdbtn");
    put_fixed64(&mut d, 7, 1.0f64.to_bits());
    put_varint_field(&mut d, 8, start);
    put_varint_field(&mut d, 9, end);
    put_varint_field(&mut d, 10, 0);
    put_varint_field(&mut d, 11, 0);
    put_varint_field(&mut d, 12, 0);
    put_str(&mut d, 13, "audio");
    put_varint_field(&mut d, 14, 6_007_200_000_000_000);
    put_str(&mut d, 15, &r.track_uri);
    put_varint_field(&mut d, 16, 470_107_845);
    put_varint_field(&mut d, 17, 470_130_752);
    put_varint_field(&mut d, 18, 1);
    put_str(&mut d, 19, "context");
    put_str(&mut d, 20, "boombox");
    put_str(&mut d, 21, "");
    put_bytes(&mut d, 22, stream_id);
    put_str(&mut d, 23, "");
    put_str(&mut d, 24, "");
    put_str(&mut d, 25, &r.context_uri);
    put_varint_field(&mut d, 26, start);
    put_varint_field(&mut d, 27, end);
    put_varint_field(&mut d, 28, 0);
    put_varint_field(&mut d, 30, 0);
    put_str(&mut d, 31, "unknown");
    put_varint_field(&mut d, 33, dur);
    put_varint_field(&mut d, 34, dur);
    put_varint_field(&mut d, 36, 0);
    put_bytes(&mut d, 38, trace_id);
    put_str(&mut d, 39, "list-player");
    put_str(&mut d, 40, &r.context_uri);
    put_str(&mut d, 43, "speaker");
    put_str(&mut d, 44, "unknown");
    for f in [45, 46, 47, 48, 50, 51, 54] {
        put_varint_field(&mut d, f, 0);
    }
    put_str(&mut d, 56, "Vorbis 160 kbps");
    put_str(&mut d, 58, "none");
    put_str(&mut d, 59, "app_integration");
    put_str(&mut d, 62, "partner_api_client");
    put_str(&mut d, 63, "partner_api_client");
    put_str(&mut d, 64, "5KxtNaVMeuins1PBBJ1Xmo");
    put_str(&mut d, 65, "ssp~06632f296dfe70e75f1dc056df71039fa71f");
    put_str(&mut d, 66, "");
    put_str(&mut d, 67, "");
    put_varint_field(&mut d, 70, 1);
    put_varint_field(&mut d, 71, 0);
    put_varint_field(&mut d, 72, 1);
    put_varint_field(&mut d, 73, start);
    for f in [74, 76, 77, 78] {
        put_varint_field(&mut d, f, 0);
    }
    put_str(&mut d, 79, "spotify");
    put_str(&mut d, 80, "PC desktop");
    put_str(&mut d, 81, "computer");
    put_str(&mut d, 82, "");
    put_str(&mut d, 84, "local");
    put_str(&mut d, 87, "fwdbtn");
    put_str(&mut d, 88, device_id);
    d
}

fn stream_data(
    r: &PlayReport,
    device_id: &str,
    playback_id: &[u8; 16],
    stream_id: &[u8; 16],
    trace_id: &[u8; 16],
) -> Vec<u8> {
    let dur = r.duration_ms.max(1);
    let start = r.start_ms;
    let end = r.end_ms;
    let mut d = Vec::new();
    put_bytes(&mut d, 1, playback_id);
    put_str(&mut d, 2, "");
    put_str(&mut d, 3, "");
    put_str(&mut d, 4, "");
    put_str(&mut d, 5, "audio");
    put_str(&mut d, 9, "partner_api_client");
    put_str(&mut d, 10, "fwdbtn");
    put_str(&mut d, 11, "partner_api_client");
    put_str(&mut d, 12, "fwdbtn");
    put_varint_field(&mut d, 13, start);
    put_varint_field(&mut d, 14, dur);
    put_varint_field(&mut d, 15, dur);
    for f in [16, 17, 19, 20] {
        put_varint_field(&mut d, f, 0);
    }
    put_varint_field(&mut d, 21, if r.shuffle { 1 } else { 0 });
    put_str(&mut d, 22, "Vorbis 160 kbps");
    put_str(&mut d, 23, &r.context_uri);
    put_str(&mut d, 24, &r.track_uri);
    put_str(&mut d, 25, "");
    put_varint_field(&mut d, 26, 0);
    put_varint_field(&mut d, 27, 0);
    put_str(&mut d, 28, "context");
    put_str(&mut d, 29, "app_integration");
    put_str(&mut d, 32, "none");
    put_str(&mut d, 34, "");
    put_str(&mut d, 35, "");
    put_varint_field(&mut d, 37, 6_007_200_000_000_000);
    put_str(&mut d, 38, "full");
    put_varint_field(&mut d, 39, 1);
    put_varint_field(&mut d, 40, 0);
    put_varint_field(&mut d, 42, 0);
    put_varint_field(&mut d, 43, 0);
    put_str(&mut d, 44, "local");
    put_str(&mut d, 45, "boombox");
    put_varint_field(&mut d, 46, 0);
    put_str(&mut d, 47, "");
    put_str(&mut d, 48, "ssp~06632f296dfe70e75f1dc056df71039fa71f");
    put_str(&mut d, 49, "");
    put_str(&mut d, 52, "");
    put_bytes(&mut d, 53, stream_id);
    put_varint_field(&mut d, 54, 0);
    put_varint_field(&mut d, 55, 1);
    put_varint_field(&mut d, 56, end);
    put_varint_field(&mut d, 57, 0);
    put_str(&mut d, 59, "5KxtNaVMeuins1PBBJ1Xmo");
    put_str(&mut d, 61, "");
    put_str(&mut d, 64, "");
    put_varint_field(&mut d, 67, 0);
    put_str(&mut d, 69, "boombox");
    put_bytes(&mut d, 70, trace_id);
    put_str(&mut d, 71, "list-player");
    put_str(&mut d, 75, "speaker");
    put_str(&mut d, 76, "unknown");
    put_str(&mut d, 77, &r.context_uri);
    put_str(&mut d, 78, "spotify");
    put_str(&mut d, 79, "PC desktop");
    put_str(&mut d, 80, "computer");
    put_str(&mut d, 82, device_id);
    d
}

fn ctx(out: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut f = Vec::new();
    put_str(&mut f, 1, name);
    put_bytes(&mut f, 2, data);
    put_bytes(out, 3, &f);
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn put_key(out: &mut Vec<u8>, field: u32, wire: u8) {
    put_varint(out, ((field as u64) << 3) | wire as u64);
}

fn put_varint_field(out: &mut Vec<u8>, field: u32, v: u64) {
    put_key(out, field, 0);
    put_varint(out, v);
}

fn put_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_key(out, field, 2);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn put_str(out: &mut Vec<u8>, field: u32, s: &str) {
    put_bytes(out, field, s.as_bytes());
}

fn put_fixed64(out: &mut Vec<u8>, field: u32, v: u64) {
    put_key(out, field, 1);
    out.extend_from_slice(&v.to_le_bytes());
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn decode_hex16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

