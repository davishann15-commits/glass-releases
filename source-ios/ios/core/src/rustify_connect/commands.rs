//! Commands another Spotify Connect device sends to this one (play, transfer,
//! pause, seek, skip, shuffle/repeat, queue). The catalog resolution is the same
//! rustify-core stack Glass uses for a local Play.
use super::*;
use rustify_core::catalog;
use rustify_core::{Pathfinder, SpClient};
use state::item;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn from_gid(bytes: &[u8]) -> Option<String> {
    let mut id = u128::from_be_bytes(bytes.try_into().ok()?);
    let mut digits = [0u8; 22];
    for digit in digits.iter_mut().rev() {
        *digit =
            b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"[(id % 62) as usize];
        id /= 62;
    }
    Some(format!(
        "spotify:track:{}",
        std::str::from_utf8(&digits).ok()?
    ))
}

fn route(uri: &str) -> Option<&'static str> {
    if uri == rustify_core::catalog::COLLECTION_TRACKS_URI
        || (uri.starts_with("spotify:user:") && uri.ends_with(":collection"))
    {
        return Some("collection");
    }
    let (kind, id) = uri.rsplit_once(':')?;
    if id.is_empty() {
        return None;
    }
    match kind {
        "spotify:track" => Some("track"),
        "spotify:episode" => Some("episode"),
        "spotify:album" => Some("album"),
        "spotify:artist" => Some("artist"),
        "spotify:playlist" => Some("playlist"),
        "spotify:show" => Some("show"),
        _ => None,
    }
}

/// Resolves a context URI into its label and tracks with rustify-core's catalog.
async fn resolve_context(jobs: &Jobs, uri: &str) -> Option<(String, Vec<Track>)> {
    let api = jobs.api.clone();
    let sp = SpClient::new(api.clone());
    let pf = Pathfinder::new(api.clone());
    match route(uri)? {
        "track" => {
            let t = catalog::load_track(&pf, uri).await.ok()?;
            Some((t.title.clone(), vec![t]))
        }
        "episode" => {
            let ep = rustify_core::podcast::load_episode(&pf, uri).await.ok()?;
            Some((ep.name.clone(), vec![ep.as_track()]))
        }
        "album" => {
            let p = catalog::load_album(&pf, uri).await.ok()?;
            Some((p.title, p.tracks))
        }
        "artist" => {
            let p = catalog::load_artist(&pf, uri).await.ok()?;
            Some((p.name, p.top_tracks))
        }
        "collection" => {
            let p = catalog::load_liked_songs_for(&sp, &api, None).await.ok()?;
            Some(("Liked Songs".into(), p.tracks))
        }
        "show" => {
            let p = rustify_core::podcast::load_show(&pf, uri, 0, 100).await.ok()?;
            Some((p.show.name, p.episodes.iter().map(|e| e.as_track()).collect()))
        }
        "playlist" => {
            let p = catalog::load_playlist_for(&sp, &api, uri, None).await.ok()?;
            Some((p.title, p.tracks))
        }
        _ => None,
    }
}

async fn load_one(jobs: &Jobs, uri: &str) -> Option<Track> {
    if !item(uri) {
        return None;
    }
    let api = jobs.api.clone();
    let pf = Pathfinder::new(api.clone());
    if uri.starts_with("spotify:episode:") {
        if let Ok(ep) = rustify_core::podcast::load_episode(&pf, uri).await {
            return Some(ep.as_track());
        }
    }
    if let Ok(t) = catalog::load_track(&pf, uri).await {
        return Some(t);
    }
    catalog::load_tracks(&api, &[uri.to_string()]).await.into_iter().next()
}

#[derive(Default)]
struct Selection {
    context: String,
    uri: String,
    uid: String,
    index: Option<usize>,
    position: u64,
    paused: bool,
    options: Value,
    queue: Vec<String>,
}

impl Selection {
    fn play(c: &Value) -> Self {
        let opts = &c["options"];
        let skip = &opts["skip_to"];
        let index = skip["track_index"].as_u64().map(|n| n as usize);
        let mut uri = text(&skip["track_uri"]).to_string();
        let uid = text(&skip["track_uid"]).to_string();
        let context = text(&c["context"]["uri"]).to_string();
        if uri.is_empty() && route(&context).is_none() {
            let tracks = &c["context"]["pages"][0]["tracks"];
            let target = tracks
                .as_array()
                .and_then(|ts| ts.iter().find(|t| !uid.is_empty() && t["uid"] == uid))
                .unwrap_or(&tracks[index.unwrap_or_default()]);
            uri = text(&target["uri"]).to_string();
        }
        Self {
            context,
            uri,
            uid,
            index,
            position: opts["seek_to"].as_u64().unwrap_or_default(),
            paused: opts["initially_paused"].as_bool().unwrap_or(false),
            options: opts["player_options_override"].clone(),
            ..Default::default()
        }
    }

    fn transfer(c: &Value, now: u64) -> Option<Self> {
        let data = TransferState::parse_from_bytes(&payload(&c["data"])?).ok()?;
        let p = data.playback.as_ref()?;
        let t = &p.current_track;
        let mut uri = t.uri.clone();
        if uri.is_empty() {
            uri = from_gid(&t.gid)?;
        }
        if !item(&uri) {
            return None;
        }
        let paused = match text(&c["options"]["restore_paused"])
            .to_ascii_lowercase()
            .as_str()
        {
            "pause" => true,
            "resume" => false,
            _ => p.is_paused,
        };
        let elapsed = now.saturating_sub(p.timestamp.max(0) as u64);
        let mut position = p.position_as_of_timestamp.max(0) as u64;
        let speed = if p.playback_speed > 0. { p.playback_speed } else { 1. };
        if !p.is_paused
            && elapsed < 300_000
            && !text(&c["options"]["restore_position"]).eq_ignore_ascii_case("last_known")
        {
            position = position.saturating_add((elapsed as f64 * speed) as u64);
        }
        let opts = &data.options;
        Some(Self {
            context: data.current_session.context.uri.clone(),
            uri,
            uid: t.uid.clone(),
            position,
            paused,
            options: json!({"shuffling_context":opts.shuffling_context,
                "repeating_track":opts.repeating_track, "repeating_context":opts.repeating_context}),
            queue: data
                .queue
                .tracks
                .iter()
                .filter(|t| t.uri.starts_with("spotify:track:") && item(&t.uri))
                .take(20)
                .map(|t| t.uri.clone())
                .collect(),
            ..Default::default()
        })
    }

    async fn resolve(&self, jobs: &Jobs) -> Option<PlayerCommand> {
        let context_ok = route(&self.context).is_some();
        let (label, tracks, context) = if context_ok {
            let (label, tracks) = resolve_context(jobs, &self.context).await?;
            (label, tracks, self.context.clone())
        } else if item(&self.uri) {
            let (label, tracks) = resolve_context(jobs, &self.uri).await?;
            (label, tracks, self.uri.clone())
        } else {
            return None;
        };
        let asked = !self.uri.is_empty() || self.index.is_some();
        let requested = self.index.unwrap_or_default();
        let index = if !asked {
            // A whole album or playlist starts with the first song that can be played.
            tracks.iter().position(|t| item(&t.uri) && t.playable)?
        } else if !self.uri.is_empty() && tracks.get(requested).is_none_or(|t| t.uri != self.uri) {
            tracks.iter().position(|t| t.uri == self.uri)?
        } else {
            requested
        };
        let track = tracks.get(index)?;
        let duration_ms = track.duration_ms;
        if !item(&track.uri) {
            return None;
        }
        Some(PlayerCommand::Transfer {
            label,
            uri: context,
            tracks,
            index,
            position_ms: if duration_ms > 0 { self.position.min(duration_ms.saturating_sub(1)) } else { self.position },
            paused: self.paused,
        })
    }
}

/// What a command asks for, without telling what is played: for the log.
pub(super) fn shape(c: &Value) -> String {
    let word = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(24).collect::<String>();
    let keys = |v: &Value| v.as_object().map_or(String::new(), |o| o.keys().map(|k| word(k)).collect::<Vec<_>>().join("+"));
    let kind = |v: &Value| word(text(v).split(':').nth(1).unwrap_or("none"));
    let context = &c["context"];
    format!(
        "{} context={} pages={} tracks={} skip={} track={} options={}",
        word(text(&c["endpoint"])),
        kind(&context["uri"]),
        context["pages"].as_array().map_or(0, Vec::len),
        context["pages"][0]["tracks"].as_array().map_or(0, Vec::len),
        keys(&c["options"]["skip_to"]),
        kind(&c["options"]["skip_to"]["track_uri"]),
        keys(&c["options"]),
    )
}

fn options(c: &Value, player: &Player) -> bool {
    let shuffle = c["shuffling_context"].as_bool();
    let context = c["repeating_context"].as_bool();
    let track = c["repeating_track"].as_bool();
    if let Some(on) = shuffle {
        player.set_shuffle(on);
    }
    if track.is_some() || context.is_some() {
        player.set_repeat(if track == Some(true) {
            RepeatMode::Track
        } else if context == Some(true) {
            RepeatMode::Context
        } else {
            RepeatMode::Off
        });
    }
    shuffle.is_some() || context.is_some() || track.is_some()
}

pub(super) async fn apply(
    c: &Value,
    jobs: &Jobs,
    player: &Player,
    _cluster: Option<&ClusterView>,
) -> Option<()> {
    let s = player.snapshot();
    let endpoint = text(&c["endpoint"]);
    log::info!(target: "glass::connect", "remote command endpoint={endpoint}");
    if endpoint == "pause" && crate::rustify_engine::playback_started_within(std::time::Duration::from_millis(2500)) {
        // Another Spotify client on the account (e.g. a desktop app that lost its
        // audio focus) can send a pause right as this device becomes active. A pause
        // in the first moments after a Play/Resume is acknowledged but not obeyed.
        log::info!(target: "glass::connect", "ignoring stray remote pause right after playback started");
        return Some(());
    }
    if !matches!(endpoint, "play" | "transfer") && !state::controllable(&s) {
        return None;
    }
    match endpoint {
        "transfer" | "play" => {
            let sel = if endpoint == "transfer" {
                Selection::transfer(c, timestamp())?
            } else {
                Selection::play(c)
            };
            let cmd = sel.resolve(jobs).await?;
            let queued = if sel.queue.is_empty() {
                vec![]
            } else {
                catalog::load_tracks(&jobs.api, &sel.queue).await
            };
            options(&sel.options, player);
            player.send(cmd);
            for track in queued.into_iter().filter(Track::is_playable) {
                player.add_to_queue(track);
            }
        }
        "pause" | "resume" => player.send(PlayerCommand::SetPaused(endpoint == "pause")),
        "seek_to" => player.seek_ms(
            c["value"]
                .as_u64()
                .or_else(|| c["position"].as_u64())?
                .min(s.duration_ms),
        ),
        "skip_next" | "skip_to_next_track" => {
            let target = text(&c["track"]["uri"]);
            if target.is_empty()
                && s.now_playing
                    .as_ref()
                    .is_some_and(|t| t.narration.is_some())
            {
                player.play_upcoming(
                    s.upcoming
                        .iter()
                        .position(|u| u.track.narration.is_none())?,
                );
            } else if target.is_empty() {
                player.next();
            } else {
                let i = s.upcoming.iter().position(|n| n.track.uri == target)?;
                player.play_upcoming(i);
            }
        }
        "skip_prev" | "skip_to_prev_track" => player.previous(),
        "set_shuffling_context" => player.set_shuffle(c["value"].as_bool()?),
        "set_repeating_track" | "set_repeating_context" => {
            let mode = if endpoint == "set_repeating_track" {
                RepeatMode::Track
            } else {
                RepeatMode::Context
            };
            if c["value"].as_bool()? {
                player.set_repeat(mode);
            } else if s.repeat == mode {
                player.set_repeat(RepeatMode::Off);
            }
        }
        "set_options" => {
            options(c, player).then_some(())?;
        }
        "add_to_queue" | "play_as_next_in_queue" => {
            let uri = text(&c["track"]["uri"]);
            let t = load_one(jobs, uri).await?;
            if endpoint == "play_as_next_in_queue" {
                player.play_next(t);
            } else {
                player.add_to_queue(t);
            }
        }
        _ => return None,
    }
    Some(())
}
