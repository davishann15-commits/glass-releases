//! A process-wide tap on everything Rustify's audio output plays. Glass's
//! visualizer registers one listener here; it runs on the audio callback and
//! must never wait (the listener uses `try_lock` and skips busy blocks).

use std::sync::OnceLock;

type Listener = Box<dyn Fn(&[f32], u16, u32) + Send + Sync>;
static LISTENER: OnceLock<Listener> = OnceLock::new();

/// Registers the one listener (samples, channels, sample rate).
pub fn set(f: Box<dyn Fn(&[f32], u16, u32) + Send + Sync>) {
    let _ = LISTENER.set(f);
}

pub(crate) fn push(samples: &[f32], channels: u16, rate: u32) {
    if let Some(f) = LISTENER.get() {
        f(samples, channels, rate);
    }
}
