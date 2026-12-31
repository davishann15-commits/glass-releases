//! Songs in another key: all of them, or each by its own amount.

use rustify_core::catalog::Track;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The furthest a song can be moved, in semitones.
pub const MAX_TRANSPOSE: i8 = rustify_audio::MAX_SHIFT as i8;

/// Semitones up or down. A song keeps its tempo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transpose {
    pub all: i8,
    /// Songs with an amount of their own, by uri. Zero keeps one as it is while the others move.
    pub songs: BTreeMap<String, i8>,
}
impl Transpose {
    pub fn of(&self, uri: &str) -> i8 {
        self.songs.get(uri).copied().unwrap_or(self.all).clamp(-MAX_TRANSPOSE, MAX_TRANSPOSE)
    }
    /// Gives one song its own amount.
    pub fn set(&mut self, uri: &str, semitones: i8) {
        if semitones == self.all {
            self.songs.remove(uri);
        } else {
            self.songs.insert(uri.into(), semitones);
        }
    }
    /// Only songs have a key, and nobody wants to hear a podcast higher.
    pub fn moves(uri: &str) -> bool {
        uri.starts_with("spotify:track:") || rustify_core::local_files::is_local_uri(uri)
    }
    pub(crate) fn shift(&self, track: &Track) -> f32 {
        if Self::moves(&track.uri) && track.narration.is_none() { self.of(&track.uri) as f32 } else { 0. }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_can_differ_from_the_others() {
        let mut t = Transpose::default();
        t.set("spotify:track:a", 3);
        assert_eq!((t.of("spotify:track:a"), t.of("spotify:track:b")), (3, 0));
        t.all = 2;
        t.set("spotify:track:b", 0);
        assert_eq!((t.of("spotify:track:b"), t.of("spotify:track:c")), (0, 2));
        t.set("spotify:track:a", 2);
        assert_eq!(t.songs.len(), 1, "the same as the others is nothing of its own");
        t.all = 100;
        assert_eq!(t.of("spotify:track:c"), MAX_TRANSPOSE);
        let track = |uri: &str| Track { uri: uri.into(), ..Default::default() };
        assert_eq!(t.shift(&track("spotify:episode:e")), 0.);
        assert_eq!(t.shift(&track("spotify:track:c")), 12.);
    }
}
