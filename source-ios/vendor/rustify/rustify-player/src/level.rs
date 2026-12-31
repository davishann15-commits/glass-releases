//! Plays all songs equally loud, as Spotify does.
use super::*;
use rustify_core::local_files;

/// What a song is multiplied by when nobody has said or measured how loud it is.
fn guess(uri: &str, wanted: VolumeLevel) -> f32 {
    let speech = uri.starts_with("spotify:episode:");
    (if speech { Loudness::SPEECH } else { Loudness::TYPICAL }).gain(wanted)
}

impl Engine {
    /// What to multiply a song by.
    pub(super) fn gain(&self, uri: &str) -> f32 {
        let Some(wanted) = self.normalize else { return 1. };
        let Some(known) = self.known_level(uri) else { return guess(uri, wanted) };
        // Within an album, a quiet song is meant to be quiet.
        let whole = self.queue.context_uri.starts_with("spotify:album:") && !self.queue.shuffle;
        known.album.filter(|_| whole).unwrap_or(known.song).gain(wanted)
    }

    fn known_level(&self, uri: &str) -> Option<SongLoudness> {
        self.levels.get(uri).or_else(|| self.levels.get(&known_relink(uri)?))
    }

    /// A preview comes as a file of its own.
    pub(super) fn clip_gain(&self) -> f32 {
        self.normalize.map_or(1., |wanted| Loudness::TYPICAL.gain(wanted))
    }

    /// The voice of the DJ is made for songs at the normal level.
    pub(super) fn voice_gain(&self) -> f32 {
        self.normalize.map_or(1., |wanted| 10f32.powf((wanted.level() - VolumeLevel::Normal.level()) / 20.))
    }

    pub(super) fn apply_gain(&mut self) {
        self.levels_seen = self.levels.serial();
        let (Some(player), Some(now)) = (&self.player, &self.state.now_playing) else { return };
        let next = self.coming.as_ref().map_or(1., |c| self.gain(&c.track.uri));
        player.set_gain(self.gain(&now.uri), next);
    }

    pub(super) fn follow_levels(&mut self) {
        if self.levels.serial() != self.levels_seen {
            self.apply_gain()
        }
    }

    /// Listens through a song on this computer whose loudness is not known, next to playback. Songs
    /// that come from Spotify now bring theirs along.
    pub(super) fn measure(&mut self, uri: &str) {
        if self.normalize.is_none() || self.measured.contains(uri) || self.known_level(uri).is_some() {
            return;
        }
        let (cache, levels) = (self.cache.clone(), self.levels.clone());
        let local = local_files::is_local_uri(uri).then(|| local_files::path_for_uri(uri)).flatten();
        let file = cache.open(uri).or_else(|| cache.open(&known_relink(uri)?));
        if local.is_none() && file.is_none() {
            return;
        }
        self.measured.insert(uri.into());
        let uri = uri.to_owned();
        std::thread::spawn(move || {
            let audio = match (local, file) {
                (Some(path), _) => StreamDecoder::file(&path),
                (None, Some((_, file))) => cached_decoder(file),
                (None, None) => return,
            };
            let measured = audio.ok().and_then(rustify_audio::measure);
            if let Some(song) = measured.and_then(|(level, peak)| Loudness::new(level, peak)) {
                levels.note(&uri, SongLoudness { song, album: None })
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(name: &str) -> (Engine, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rustify-level-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = AudioCache::new(&dir, 1 << 20);
        let loader = Loader::new(ApiClient::new("test"), cache.clone()).unwrap();
        (Engine::new(Default::default(), mpsc::channel().1, loader, cache, Arc::new(EqShared::new())), dir)
    }

    #[test]
    fn songs_get_equally_loud_and_an_album_stays_as_it_was_made() {
        let (mut engine, dir) = engine("gain");
        let db = |engine: &Engine, uri| (20. * engine.gain(uri).log10() * 100.).round() / 100.;
        let loud = |level| Loudness { level, peak: 0. };
        engine.levels.note("loud", SongLoudness { song: loud(-6.), album: Some(loud(-9.)) });
        engine.levels.note("soft", SongLoudness { song: loud(-13.), album: Some(loud(-9.)) });
        assert_eq!((db(&engine, "loud"), db(&engine, "soft")), (-8., -1.));
        // Nobody knows it yet, so it is played like most songs.
        assert_eq!((db(&engine, "new"), db(&engine, "spotify:episode:new")), (-6., 0.));
        engine.queue.context_uri = "spotify:album:a".into();
        assert_eq!((db(&engine, "loud"), db(&engine, "soft")), (-5., -5.));
        engine.queue.shuffle = true;
        assert_eq!((db(&engine, "loud"), db(&engine, "soft")), (-8., -1.));
        engine.normalize = Some(VolumeLevel::Quiet);
        assert_eq!(db(&engine, "loud"), -13.);
        engine.normalize = None;
        assert_eq!((engine.gain("loud"), engine.gain("new"), engine.voice_gain(), engine.clip_gain()), (1., 1., 1., 1.));
        let _ = std::fs::remove_dir_all(dir);
    }
}
