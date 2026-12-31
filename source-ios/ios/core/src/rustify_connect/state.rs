use super::*;
use rustify_player::UpcomingSource;

pub(super) fn item(uri: &str) -> bool {
    let Some((kind, id)) = uri.rsplit_once(':') else {
        return false;
    };
    matches!(kind, "spotify:track" | "spotify:episode") && valid_id(id)
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

fn provided(track: &Track, provider: &str, index: usize) -> ProvidedTrack {
    let mut metadata = HashMap::from([
        ("title".into(), track.title.clone()),
        ("artist_name".into(), track.artist_names.clone()),
        ("duration".into(), track.duration_ms.to_string()),
    ]);
    if let Some(album) = &track.album {
        metadata.insert("album_title".into(), album.name.clone());
    }
    if let Some(url) = track.art.pick(640) {
        if let Some(id) = url.strip_prefix("https://i.scdn.co/image/") {
            metadata.insert("image_url".into(), format!("spotify:image:{id}"));
        }
    }
    let (uri, provider) = if track.narration.is_some() {
        metadata.insert("is_narration".into(), "true".into());
        metadata.insert("lexicon_set_type".into(), "your_dj".into());
        ("spotify:media:0000000000000000000000".into(), "narration")
    } else {
        (track.uri.clone(), provider)
    };
    ProvidedTrack {
        uri,
        uid: format!("{provider}:{index}"),
        metadata,
        provider: provider.into(),
        album_uri: track
            .album
            .as_ref()
            .map(|a| a.uri.clone())
            .unwrap_or_default(),
        artist_uri: track
            .artists
            .first()
            .map(|a| a.uri.clone())
            .unwrap_or_default(),
        ..Default::default()
    }
}

fn context_track(t: &ProvidedTrack) -> ContextTrack {
    ContextTrack {
        uri: t.uri.clone(),
        uid: t.uid.clone(),
        ..Default::default()
    }
}

fn transfer_data(remote: &RemoteState) -> TransferState {
    let mut page = ContextPage::new();
    page.tracks.push(context_track(&remote.track));
    let mut queue = Queue::new();
    for next in &remote.next_tracks {
        if next.provider == "queue" {
            queue.tracks.push(context_track(next));
        } else {
            page.tracks.push(context_track(next));
        }
    }
    TransferState {
        options: remote.options.clone(),
        playback: MessageField::some(Playback {
            timestamp: remote.timestamp,
            position_as_of_timestamp: remote.position_as_of_timestamp as i32,
            playback_speed: 1.,
            is_paused: remote.is_paused,
            current_track: MessageField::some(context_track(&remote.track)),
            ..Default::default()
        }),
        current_session: MessageField::some(Session {
            context: MessageField::some(PlaybackContext {
                uri: remote.context_uri.clone(),
                pages: vec![page],
                ..Default::default()
            }),
            current_uid: remote.track.uid.clone(),
            original_session_id: remote.session_id.clone(),
            ..Default::default()
        }),
        queue: MessageField::some(queue),
        logical_playback_identifier: remote.logical_playback_identifier.clone(),
        ..Default::default()
    }
}

fn active(s: &PlayerState) -> bool {
    (s.is_playing() || s.audio_loading) && controllable(s)
}

pub(super) fn controllable(s: &PlayerState) -> bool {
    s.now_playing.as_ref().is_some_and(|t| {
        item(&t.uri) || (s.context_uri == rustify_core::dj::URI && t.narration.is_some())
    })
}

/// The quality fields reported to Spotify Connect, taken from the stream
/// Rustify is actually playing rather than fixed constants.
fn playback_quality(
    quality: rustify_core::spclient::AudioQuality,
    format: Option<u32>,
    sample_rate: u32,
) -> PlaybackQuality {
    use rustify_core::spclient::AudioQuality;
    // BitrateLevel: unknown 0, low 1, normal 2, high 3, very_high 4,
    // hifi 5, hifi24 6. HiFiStatus: none 0, off 1, on 2.
    let (bitrate_level, hifi_status, bit_depth) = match format {
        Some(22) => (6, 2, 24),
        Some(16) => (5, 2, 16),
        Some(2) => (4, 1, 0),
        Some(1) => (3, 1, 0),
        Some(0) => (2, 1, 0),
        _ => (0, 1, 0),
    };
    let target = match quality {
        AudioQuality::Auto => bitrate_level,
        AudioQuality::Lossless => 5,
        AudioQuality::VeryHigh => 4,
        AudioQuality::High => 3,
        AudioQuality::Normal | AudioQuality::Low => 2,
    };
    let local = format == Some(100);
    PlaybackQuality {
        bitrate_level,
        // best_matching for streams, local_file for a local track.
        strategy: if local { 5 } else { 1 },
        target_bitrate_level: target,
        target_bitrate_available: target != 0 && bitrate_level >= target,
        hifi_status,
        playing_sample_rate_hz: sample_rate as i32,
        playing_bit_depth: bit_depth,
        ..Default::default()
    }
}

/// How long Spotify sees a pause when a private session begins.
const SWITCH_PAUSE: Duration = Duration::from_millis(1500);

pub(super) struct Publisher {
    pub request: PutStateRequest,
    previous: Arc<PlayerState>,
    sent: Instant,
    dirty: bool,
    activating: bool,
    pub yielding: bool,
    revision: i64,
    needs_state_updates: bool,
    /// Whether Spotify keeps what plays to itself.
    pub private: Arc<AtomicBool>,
    switching: Option<Instant>,
    /// Send the song as a new playback.
    restart: bool,
}

impl Publisher {
    pub fn new(id: &str, s: Arc<PlayerState>) -> Self {
        Self {
            request: initial(id, s.volume),
            previous: s,
            sent: Instant::now(),
            dirty: false,
            activating: false,
            yielding: false,
            revision: 0,
            needs_state_updates: false,
            private: Arc::new(AtomicBool::new(true)),
            switching: None,
            restart: false,
        }
    }

    /// The first message of a connection.
    pub fn registration(&mut self, volume: f32) -> PutStateRequest {
        if !self.request.is_active {
            self.set_private(self.private.load(Ordering::Relaxed));
        }
        let info = &self.request.device.device_info;
        let mut r = initial(&info.device_id, volume);
        let dev = r.device.mut_or_insert_default();
        dev.device_info.mut_or_insert_default().is_private_session = info.is_private_session;
        r
    }

    fn set_private(&mut self, on: bool) {
        let dev = self.request.device.mut_or_insert_default();
        dev.device_info.mut_or_insert_default().is_private_session = on;
    }

    pub fn acknowledge(&mut self, from: String, message: u32) {
        self.request.last_command_sent_by_device_id = from;
        self.request.last_command_message_id = message;
        self.dirty = true;
    }

    pub fn activate(&mut self) {
        self.yielding = false;
        self.activating = true;
    }

    // Keep ownership across transport failures only. Registration is always
    // passive so we can see if someone else took over while we were offline.
    pub fn registered(&mut self, cluster: &Cluster) -> bool {
        self.request.last_command_sent_by_device_id.clear();
        self.request.last_command_message_id = 0;
        self.revision = i64::MIN;
        self.dirty = self.request.is_active;
        self.observe(cluster)
    }

    pub fn observe(&mut self, cluster: &Cluster) -> bool {
        if cluster.changed_timestamp_ms <= self.revision {
            return false;
        }
        self.revision = cluster.changed_timestamp_ms;
        if cluster.needs_state_updates && !self.needs_state_updates && self.request.is_active {
            self.dirty = true;
        }
        self.needs_state_updates = cluster.needs_state_updates;
        if self.request.is_active
            && !self.activating
            && !self.yielding
            && !cluster.active_device_id.is_empty()
            && cluster.active_device_id != self.request.device.device_info.device_id
        {
            self.yielding = true;
            self.dirty = true;
            return true;
        }
        false
    }

    /// Spotify tells Discord nothing about a private session, not even that one has begun. So the
    /// song has to pause first, or it stays in Discord until it ends. The other way round Discord
    /// takes notice of a new playback only, and the song that plays becomes one.
    pub fn update(&mut self, s: Arc<PlayerState>) -> bool {
        let private = self.private.load(Ordering::Relaxed);
        if self.switching.is_some_and(|at| at.elapsed() < SWITCH_PAUSE) {
            return false;
        }
        let paused = self.switching.take().is_some();
        if paused || self.request.device.device_info.is_private_session != private {
            self.dirty = true;
            if private && !paused && self.request.is_active && !self.yielding && s.is_playing() {
                self.switching = Some(Instant::now());
                return self.publish(Arc::new(PlayerState {
                    playing: false,
                    paused: true,
                    ..(*s).clone()
                }));
            }
            self.set_private(private);
            self.restart = !private;
        }
        self.publish(s)
    }

    fn publish(&mut self, s: Arc<PlayerState>) -> bool {
        let old = &self.previous;
        let was_active = self.request.is_active;
        if self.yielding && active(&s) {
            return false;
        }
        if self.activating && !active(&s) && !s.paused && s.error.is_none() {
            return false;
        }
        let is_active = !self.yielding
            && (active(&s) || (s.paused && (was_active || self.activating) && controllable(&s)));
        self.yielding = false;
        self.activating = false;
        let elapsed = self.sent.elapsed().as_millis() as u64;
        let expected = old
            .position_ms
            .saturating_add(if old.is_playing() { elapsed } else { 0 });
        let changed_track = old.now_playing.as_ref().map(|t| &t.uri)
            != s.now_playing.as_ref().map(|t| &t.uri)
            || old.finished_serial != s.finished_serial
            || old.context_index != s.context_index;
        let new_playback = std::mem::take(&mut self.restart) || changed_track;
        let changed_queue = !Arc::ptr_eq(&old.upcoming, &s.upcoming);
        let changed = changed_track
            || changed_queue
            || old.context_uri != s.context_uri
            || old.paused != s.paused
            || old.playing != s.playing
            || old.audio_loading != s.audio_loading
            || s.position_ms.abs_diff(expected) > 800
            || (s.is_playing() && elapsed > 30000);
        if !self.dirty
            && was_active == is_active
            && !(is_active && changed)
            && s.volume == old.volume
        {
            return false;
        }
        let r = &mut self.request;
        r.message_id = r.message_id.wrapping_add(1);
        r.client_side_timestamp = timestamp();
        r.put_state_reason = if was_active && !is_active {
            PutStateReason::BECAME_INACTIVE
        } else if old.volume != s.volume && (!is_active || !changed) {
            PutStateReason::VOLUME_CHANGED
        } else {
            PutStateReason::PLAYER_STATE_CHANGED
        }
        .into();
        let dev = r.device.mut_or_insert_default();
        dev.device_info.mut_or_insert_default().volume =
            (s.volume.clamp(0., 1.) * 65535.).round() as u32;
        r.is_active = is_active;
        if is_active {
            let t = s.now_playing.as_ref().unwrap();
            let p = dev.player_state.mut_or_insert_default();
            if !was_active || old.context_uri != s.context_uri {
                p.session_id = Uuid::new_v4().to_string();
            }
            if !was_active || new_playback {
                p.playback_id = Uuid::new_v4().simple().to_string();
                p.logical_playback_identifier = p.playback_id.clone();
                r.started_playing_at = r.client_side_timestamp;
            }
            if !was_active || new_playback {
                r.has_been_playing_for_ms = 0;
            } else if old.is_playing() {
                r.has_been_playing_for_ms = r.has_been_playing_for_ms.saturating_add(elapsed);
            }
            p.timestamp = r.client_side_timestamp as i64;
            p.context_uri = if s.context_uri.starts_with("spotify:")
                && !s.context_uri.starts_with("spotify:local")
            {
                s.context_uri.clone()
            } else {
                t.uri.clone()
            };
            p.context_url = format!("context://{}", p.context_uri);
            let context_uri = p.context_uri.clone();
            p.track = MessageField::some(provided(t, "context", s.context_index));
            if let Some(track) = p.track.as_mut() {
                track
                    .metadata
                    .insert("context_uri".into(), context_uri.clone());
                track
                    .metadata
                    .insert("requested_uri".into(), t.uri.clone());
                track.metadata.insert("track_player".into(), "audio".into());
                track.metadata.insert("media.type".into(), "audio".into());
                track
                    .metadata
                    .insert("playback_speed".into(), format!("{:.6}", s.speed()));
                if t.narration.is_some() {
                    track
                        .metadata
                        .insert("duration".into(), s.duration_ms.to_string());
                }
            }
            p.context_metadata.insert("uri".into(), context_uri);
            p.context_metadata
                .insert("play_source".into(), "local_play".into());
            if !s.context_label.is_empty() {
                p.context_metadata
                    .insert("context_description".into(), s.context_label.clone());
            }
            p.play_origin = MessageField::some(PlayOrigin {
                feature_identifier: "partner_api_client".into(),
                referrer_identifier: "app_integration".into(),
                ..Default::default()
            });
            p.playback_quality = MessageField::some(playback_quality(
                rustify_core::spclient::audio_quality(),
                s.stream_format,
                s.sample_rate,
            ));
            p.index = MessageField::some(ContextIndex {
                track: s.context_index as u32,
                ..Default::default()
            });
            p.position_as_of_timestamp = s.position_ms as i64;
            p.position = p.position_as_of_timestamp;
            p.duration = s.duration_ms as i64;
            p.playback_speed = s.speed() as f64;
            p.is_playing = true;
            p.is_paused = s.paused;
            p.is_buffering = s.audio_loading;
            p.options = MessageField::some(ContextPlayerOptions {
                shuffling_context: s.shuffle,
                repeating_track: s.repeat == RepeatMode::Track,
                repeating_context: s.repeat == RepeatMode::Context,
                ..Default::default()
            });
            if !was_active || changed_queue || changed_track {
                p.queue_revision = Uuid::new_v4().simple().to_string();
                p.next_tracks = s
                    .upcoming
                    .iter()
                    .filter(|n| item(&n.track.uri))
                    .take(20)
                    .map(|n| {
                        let (provider, index) = match n.source {
                            UpcomingSource::UserQueue(i) => ("queue", i),
                            UpcomingSource::Context(i) => ("context", i),
                            UpcomingSource::Autoplay(i) => ("autoplay", i),
                        };
                        provided(&n.track, provider, index)
                    })
                    .collect();
            }
            dev.transfer_data = transfer_data(p).write_to_bytes().unwrap_or_default();
        } else {
            dev.player_state = MessageField::some(RemoteState::new());
            dev.transfer_data.clear();
            r.started_playing_at = 0;
            r.has_been_playing_for_ms = 0;
        }
        self.sent = Instant::now();
        self.previous = s;
        self.dirty = false;
        true
    }
}

