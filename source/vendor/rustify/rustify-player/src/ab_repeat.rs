//! Transient loop markers for seekable audio. No queue or repeat-mode changes.
pub const MIN_AB_GAP_MS: u64 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AbRepeat {
    #[default]
    Off,
    Start(u64),
    Active { start_ms: u64, end_ms: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbRepeatAction {
    SetStart,
    SetEnd,
    Clear,
}

impl AbRepeat {
    /// Returns whether the marker state changed. Invalid endpoints keep the previous state.
    pub fn apply(&mut self, action: AbRepeatAction, position_ms: u64, duration_ms: u64) -> bool {
        let before = *self;
        match action {
            AbRepeatAction::Clear => self.clear(),
            AbRepeatAction::SetStart if position_ms <= duration_ms.saturating_sub(MIN_AB_GAP_MS)
                && duration_ms >= MIN_AB_GAP_MS =>
                *self = Self::Start(position_ms),
            AbRepeatAction::SetEnd => {
                if let Self::Start(start_ms) = *self {
                    if position_ms <= duration_ms && position_ms.saturating_sub(start_ms) >= MIN_AB_GAP_MS {
                        *self = Self::Active { start_ms, end_ms: position_ms };
                    }
                }
            }
            _ => {}
        }
        *self != before
    }

    pub fn clear(&mut self) { *self = Self::Off; }

    pub fn bounds(self) -> Option<(u64, u64)> {
        match self {
            Self::Active { start_ms, end_ms } => Some((start_ms, end_ms)),
            _ => None,
        }
    }

    /// Loop only while playing; an EOF at B is handled before auto-advance.
    pub fn loop_target(self, position_ms: u64, duration_ms: u64, playing: bool, finished: bool) -> Option<u64> {
        let (start, end) = self.bounds()?;
        (playing && end <= duration_ms && end.saturating_sub(start) >= MIN_AB_GAP_MS
            && (finished || position_ms < start || position_ms >= end)).then_some(start)
    }

    /// A manual seek outside the selected span returns to A. Clear to seek elsewhere.
    pub fn seek_target(self, requested_ms: u64) -> u64 {
        match self.bounds() {
            Some((start, end)) if requested_ms < start || requested_ms >= end => start,
            _ => requested_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AbRepeatAction::*;

    #[test]
    fn ab_repeat_validates_both_markers() {
        let mut markers = AbRepeat::default();
        assert!(!markers.apply(SetEnd, 500, 1000));
        assert!(!markers.apply(SetStart, 501, 1000));
        assert!(!markers.apply(SetStart, 0, 499));
        assert!(markers.apply(SetStart, 100, 1000));
        assert!(!markers.apply(SetEnd, 0, 1000));
        assert!(!markers.apply(SetEnd, 599, 1000));
        assert!(!markers.apply(SetEnd, 1001, 1000));
        assert_eq!(markers, AbRepeat::Start(100));
        assert!(markers.apply(SetEnd, 600, 1000));
        assert_eq!(markers.bounds(), Some((100, 600)));
        assert!(markers.apply(Clear, 0, 0));
        assert!(!markers.apply(Clear, 0, 0));
    }
    #[test]
    fn ab_repeat_pause_seek_and_eof() {
        let mut markers = AbRepeat::Start(100);
        markers.apply(SetEnd, 1000, 1000);
        assert_eq!(markers.loop_target(999, 1000, true, false), None);
        assert_eq!(markers.loop_target(1000, 1000, true, false), Some(100));
        assert_eq!(markers.loop_target(999, 1000, true, true), Some(100));
        assert_eq!(markers.loop_target(1000, 1000, false, true), None);
        assert_eq!(markers.loop_target(1000, 999, true, true), None);
        assert_eq!(markers.seek_target(50), 100);
        assert_eq!(markers.seek_target(999), 999);
        assert_eq!(markers.seek_target(1000), 100);
        markers.clear();
        assert_eq!(markers.seek_target(1000), 1000);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "requires a local audio output (run using an isolated ALSA null sink)"]
fn ab_repeat_synthetic_wav_output() {
    use rustify_audio::{EqShared, Player, StreamDecoder};
    use std::{sync::Arc, time::{Duration, Instant}};

    // Three seconds of generated mono PCM; no provider session, no external data.
    let mut bytes = b"RIFF".to_vec();
    let length = 48_000u32;
    bytes.extend((36 + length).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(length.to_le_bytes());
    for frame in 0..(length / 2) {
        bytes.extend((((frame % 80) as i16 - 40) * 80).to_le_bytes());
    }
    let path = std::env::temp_dir().join(format!("rustify-ab-repeat-{}.wav", std::process::id()));
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); }
    }
    let fixture = Fixture(path);
    std::fs::write(&fixture.0, bytes).unwrap();
    let decoder = StreamDecoder::file(&fixture.0).unwrap();
    let output = Player::play_decoder(decoder, 3000, None, Arc::new(EqShared::new()), 0.0, "").unwrap();
    output.pause();
    let mut state = AbRepeat::Off;
    assert!(state.apply(AbRepeatAction::SetStart, 200, 3000));
    assert!(state.apply(AbRepeatAction::SetEnd, 1000, 3000));
    output.seek_ms(200).unwrap();
    assert_eq!(output.position_ms(), 200);
    output.resume();
    let start = Instant::now();
    let mut loops = 0;
    while start.elapsed() < Duration::from_secs(6) && loops < 3 {
        assert!(output.stream_error().is_none());
        if let Some(target) = state.loop_target(output.position_ms(), 3000, true, output.is_finished()) {
            assert_eq!(target, 200);
            output.pause();
            output.seek_ms(target).unwrap();
            assert_eq!(output.position_ms(), 200);
            output.resume();
            loops += 1;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(loops, 3, "local decoder/output never completed three loops");
    state.clear();
    assert_eq!(state.seek_target(1500), 1500);
    output.pause();
    output.seek_ms(1500).unwrap();
    assert_eq!(output.position_ms(), 1500);
}
