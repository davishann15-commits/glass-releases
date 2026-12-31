//! Audio effects: the 6-band equalizer and mono downmix settings. The equalizer
//! runs in Rustify's audio output callback (see `rustify_engine`); settings
//! changes take effect live.

use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DspState {
    pub eq_enabled: bool,
    pub gains: [f32; 6],
    pub mono: bool,
}

/// Shared between the UI thread (writes) and the playback engine (reads).
pub struct DspParams {
    state: Mutex<DspState>,
}

impl DspParams {
    pub fn new(state: DspState) -> Self {
        Self { state: Mutex::new(state) }
    }
    pub fn set(&self, s: DspState) {
        let mut cur = self.state.lock().unwrap();
        if *cur != s {
            *cur = s;
        }
    }
    pub fn get(&self) -> DspState {
        *self.state.lock().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let p = DspParams::new(DspState { eq_enabled: false, gains: [0.0; 6], mono: false });
        assert_eq!(p.get(), DspState { eq_enabled: false, gains: [0.0; 6], mono: false });
        let s = DspState { eq_enabled: true, gains: [1.0, -2.0, 3.0, 0.0, 0.0, 0.0], mono: true };
        p.set(s);
        assert_eq!(p.get(), s);
    }
}
