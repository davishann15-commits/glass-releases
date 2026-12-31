//! Transition previews borrow the local output while leaving the queue, repeat mode,
//! now-playing metadata and playback generation alone.
use super::*;

pub(super) struct Preview {
    songs: [(String, u64); 2],
    /// Semitones both songs are moved by.
    shifts: [f32; 2],
    paces: [f32; 2],
    vinyl: bool,
    gains: [f32; 2],
    blend: Blend,
    output: Option<AudioOutput>,
    requested: Instant,
    pub(super) running: bool,
    incoming: bool,
    lead_in: bool,
}

/// A short sound of its own, such as the preview of a song. It begins again at its end.
pub(super) struct Clip {
    data: Arc<Vec<u8>>,
    output: AudioOutput,
    muted: bool,
    /// How often it may still begin again. Its window may be hidden, and nobody would stop it.
    left: u8,
}
/// How often a clip begins again.
const REPEATS: u8 = 10;

impl Engine {
    /// Plays `data`, an MP3 file, in place of the clip before it. What plays in the queue goes on.
    pub(super) fn play_clip(&mut self, data: Arc<Vec<u8>>, muted: bool) {
        self.stop_clip();
        match self.open_clip(&data, muted) {
            Ok(output) => {
                self.clip = Some(Clip { data, output, muted, left: REPEATS });
                self.state.clip = Some(0.)
            }
            Err(message) => {
                self.state.error = Some(message);
                self.state.error_serial = self.state.error_serial.wrapping_add(1)
            }
        }
        self.publish()
    }

    fn open_clip(&self, data: &Arc<Vec<u8>>, muted: bool) -> Result<AudioOutput, String> {
        let volume = if muted { 0. } else { self.state.volume };
        AudioOutput::play_decoder(StreamDecoder::bytes(data.clone(), "mp3")?.levelled(self.clip_gain()), 0, self.output.as_deref(), self.eq.clone(), volume, "Rustify Preview")
    }

    pub(super) fn stop_clip(&mut self) {
        if let Some(clip) = self.clip.take() {
            clip.output.fade_out(Duration::from_millis(140))
        }
        if self.state.clip.take().is_some() {
            self.publish()
        }
    }

    pub(super) fn mute_clip(&mut self, muted: bool) {
        let volume = if muted { 0. } else { self.state.volume };
        if let Some(clip) = &mut self.clip {
            clip.muted = muted;
            clip.output.set_volume(volume)
        }
    }

    /// Whether there is one that plays.
    pub(super) fn clip_tick(&mut self) -> bool {
        let Some(clip) = &self.clip else { return false };
        if clip.output.is_finished() || clip.output.is_lost() {
            let (data, muted, left) = (clip.data.clone(), clip.muted, clip.left);
            match self.open_clip(&data, muted).ok().filter(|_| left > 0 && !clip.output.is_lost()) {
                Some(output) => self.clip = Some(Clip { data, output, muted, left: left - 1 }),
                None => {
                    self.stop_clip();
                    return false;
                }
            }
        }
        let Some(clip) = &self.clip else { return false };
        // In steps of a tenth of a second, which is enough for a line that fills up.
        let at = clip.output.position_ms() / 100 * 100;
        let share = (at as f32 / clip.output.total_ms().max(1) as f32).min(1.);
        if self.state.clip != Some(share) {
            self.state.clip = Some(share);
            self.publish()
        }
        true
    }

    fn before_clip(&mut self, command: &PlayerCommand) {
        let Some(clip) = &self.clip else { return };
        match command {
            PlayerCommand::SetVolume(v) if !clip.muted => clip.output.set_volume(v.clamp(0., 1.5)),
            // What the listener wants to hear now is something else.
            PlayerCommand::PlayContext { .. }
            | PlayerCommand::PlayTrack(_)
            | PlayerCommand::PlayUpcoming(_)
            | PlayerCommand::TogglePause
            | PlayerCommand::SetPaused(false)
            | PlayerCommand::Next
            | PlayerCommand::Previous
            | PlayerCommand::Transfer { .. }
            | PlayerCommand::Stop
            | PlayerCommand::PreviewMix { .. } => self.stop_clip(),
            _ => (),
        }
    }

    pub(super) fn before_command(&mut self, command: &PlayerCommand) {
        self.before_clip(command);
        if self.preview.is_none() {
            return;
        }
        match command {
            PlayerCommand::SetVolume(v) => {
                if let Some(out) = self.preview.as_ref().and_then(|p| p.output.as_ref()) {
                    out.set_volume(v.clamp(0., 1.5));
                }
            }
            PlayerCommand::Prefetch(_)
            | PlayerCommand::SetMix { .. }
            | PlayerCommand::SetEqualizer { .. }
            | PlayerCommand::EditMix { .. }
            | PlayerCommand::PreviewMix { .. }
            | PlayerCommand::StopMixPreview
            | PlayerCommand::HoldMixPreview => {}
            _ => self.stop_preview(),
        }
    }

    pub(super) fn edit_mix(
        &mut self,
        context: String,
        songs: [(String, u64); 2],
        blend: Option<Blend>,
        audition: bool,
    ) {
        let current = self.state.context_uri == context
            && self
                .state
                .mixing_from
                .as_ref()
                .map(|(uri, _)| uri)
                .or(self.bypassed_from.as_ref())
                .is_some_and(|uri| *uri == songs[0].0)
            && self
                .state
                .now_playing
                .as_ref()
                .is_some_and(|t| t.uri == songs[1].0);
        if current {
            if let Some(player) = &self.player {
                if let Some(b) = blend {
                    if player.update_blend(b, false) {
                        self.bypassed_from = None;
                        self.state.mixing = true;
                        self.state.mixing_from = Some((songs[0].0.clone(), b));
                        self.state.position_ms = player.position_ms();
                        self.publish();
                    }
                } else if audition && player.bypass_blend() {
                    self.bypassed_from = Some(songs[0].0.clone());
                    self.state.mixing = false;
                    self.state.mixing_from = None;
                    self.publish();
                } else {
                    player.finish_blend();
                    self.end_blend();
                }
            }
        }
        if !audition {
            return;
        }
        let Some(blend) = blend else {
            self.stop_preview();
            return;
        };
        if let Some(p) = self.preview.as_mut().filter(|p| p.songs == songs) {
            if p.output
                .as_ref()
                .is_none_or(|out| out.update_blend(blend, true))
            {
                p.blend = blend;
                p.lead_in = false;
                p.requested = Instant::now();
                return;
            }
        }
        if current && self.state.is_playing() {
            self.stop_preview();
            return;
        }
        // Already past the overlap, or this is the first edit since Stop.
        self.cue_preview(songs, blend, false);
    }

    pub(super) fn cue_preview(&mut self, songs: [(String, u64); 2], blend: Blend, lead_in: bool) {
        if let Some(old) = self.preview.take().and_then(|p| p.output) {
            old.fade_out(Duration::from_millis(140));
        }
        for (uri, _) in &songs {
            self.prefetch_uri(uri);
        }
        let shifts = [0, 1].map(|n| self.transpose.of(&songs[n].0) as f32);
        let paces = [0, 1].map(|n| self.paces.of(&songs[n].0));
        let vinyl = self.paces.vinyl;
        let gains = [0, 1].map(|n| self.gain(&songs[n].0));
        self.preview = Some(Preview {
            songs,
            shifts,
            paces,
            vinyl,
            gains,
            blend,
            output: None,
            requested: Instant::now(),
            running: false,
            incoming: false,
            lead_in,
        });
        self.state.mix_preview = Some(0.);
        self.publish();
    }

    pub(super) fn stop_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            if let Some(output) = preview.output {
                output.fade_out(Duration::from_millis(140));
            }
        }
        if self.preview_holds_main {
            self.preview_holds_main = false;
            if let Some(player) = self.player.as_ref().filter(|_| self.state.is_playing()) {
                player.resume();
            }
        }
        if self.state.mix_preview.take().is_some() {
            self.publish();
        }
    }

    /// Stops the sounding audition at the start of a drag but keeps the main
    /// output paused, so moving a control stays silent until it is released.
    pub(super) fn hold_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            if let Some(output) = preview.output {
                output.fade_out(Duration::from_millis(140));
            }
        }
        if self.state.mix_preview.take().is_some() {
            self.publish();
        }
    }

    /// Also driven by the idle loop, so minimizing or closing the editor cannot leave
    /// a timer running against a different song. Progress comes from the audio clock.
    pub(super) fn preview_tick(&mut self) -> bool {
        let clip = self.clip_tick();
        let Some(preview) = &mut self.preview else {
            return clip;
        };
        let result = preview.tick(
            &self.cache,
            &self.loader,
            self.output.as_deref(),
            self.eq.clone(),
            self.state.volume,
            self.player.as_ref(),
        );
        if self.preview.as_ref().is_some_and(|p| p.running) {
            self.preview_holds_main = true;
        }
        match result {
            Ok(Some(progress)) => {
                if self.state.mix_preview != Some(progress) {
                    self.state.mix_preview = Some(progress);
                    self.publish();
                }
                true
            }
            Ok(None) | Err(_) => {
                if let Err(message) = result {
                    self.state.error = Some(message);
                    self.state.error_serial = self.state.error_serial.wrapping_add(1);
                }
                self.stop_preview();
                false
            }
        }
    }
}

impl Preview {
    fn tick(
        &mut self,
        cache: &AudioCache,
        loader: &Loader,
        device: Option<&str>,
        eq: Arc<EqShared>,
        volume: f32,
        main: Option<&AudioOutput>,
    ) -> Result<Option<f32>, String> {
        let b = self.blend;
        if self.requested.elapsed() > Duration::from_millis(25_000 + 2 * b.length_ms) {
            return Err("Transition preview timed out".into());
        }
        if self.output.is_none() {
            if self.songs.iter().any(|(uri, _)| loader.loading(uri)) {
                return Ok(Some(0.));
            }
            let decoder = |uri: &str| {
                if let Some(path) = rustify_core::local_files::is_local_uri(uri)
                    .then(|| rustify_core::local_files::path_for_uri(uri))
                    .flatten()
                {
                    return StreamDecoder::file(&path);
                }
                let (_, file) = cache
                    .open(uri)
                    .or_else(|| cache.open(&known_relink(uri)?))
                    .ok_or("Transition preview unavailable")?;
                StreamDecoder::cached(file)
            };
            let [(a, first), (c, second)] = &self.songs;
            let output = AudioOutput::cue_decoder(decoder(a)?.transposed(self.shifts[0]).paced(self.paces[0]).vinyl(self.vinyl).levelled(self.gains[0]), *first, device, eq, volume)?;
            output.seek_ms(
                b.leave_ms
                    .saturating_sub(if self.lead_in { 3000 } else { 0 }),
            )?;
            if !output.blend_into(decoder(c)?.transposed(self.shifts[1]).paced(self.paces[1]).vinyl(self.vinyl).levelled(self.gains[1]), *second, b) {
                return Err("Transition preview unavailable".into());
            }
            self.output = Some(output);
        }
        let Some(out) = &self.output else {
            return Ok(None);
        };
        if let Some(err) = out.stream_error() {
            return Err(err);
        }
        if out.is_lost() || out.is_finished() {
            return Ok(None);
        }
        if !self.running && out.blend_ready() {
            if let Some(main) = main {
                main.pause();
            }
            out.resume();
            self.running = true;
        }
        self.incoming |= out.take_handover();
        if !self.incoming {
            return Ok(Some(0.));
        }
        let position = out.position_ms();
        let (elapsed, all) = (position.saturating_sub(b.enter_ms) as f32, b.entered_ms(self.paces).max(1.));
        Ok((elapsed < all + 1500.).then(|| (elapsed / all).min(1.)))
    }
}
