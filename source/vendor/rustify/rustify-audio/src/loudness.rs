//! Measures how loud a song is, the way of ITU-R BS.1770 that streaming services use.

use crate::eq::{Biquad, State};
use crate::StreamDecoder;

/// Longer ones are judged by their beginning.
const LONGEST_SECS: u64 = 20 * 60;

/// Reads all of `audio`. Gives its loudness in LUFS and its highest peak in dB, or `None` when
/// there is only silence.
pub fn measure(mut audio: StreamDecoder) -> Option<(f32, f32)> {
    let mut meter = Meter::new(audio.rate, audio.channels);
    loop {
        meter.push(audio.samples());
        // What is broken further on does not change what was heard up to there.
        if meter.steps.len() as u64 > LONGEST_SECS * 10 || !audio.advance().unwrap_or(false) {
            return meter.read();
        }
    }
}

struct Meter {
    /// As the head makes high sounds louder, and as the ear hears low ones quieter.
    filters: [Biquad; 2],
    states: Vec<[State; 2]>,
    /// Frames in a tenth of a second.
    step: usize,
    frames: usize,
    energy: f64,
    /// Mean energy of each tenth of a second.
    steps: Vec<f64>,
    peak: f32,
}

impl Meter {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            filters: Biquad::hearing(rate as f64),
            states: vec![Default::default(); channels.max(1)],
            step: (rate as usize / 10).max(1),
            frames: 0,
            energy: 0.,
            steps: Vec::new(),
            peak: 0.,
        }
    }

    fn push(&mut self, samples: &[f32]) {
        let channels = self.states.len();
        // One channel is played on both sides.
        let sides = if channels == 1 { 2. } else { 1. };
        let [head, ear] = self.filters;
        for frame in samples.chunks_exact(channels) {
            for (&x, [a, b]) in frame.iter().zip(&mut self.states) {
                let x = if x.is_finite() { x.clamp(-16., 16.) } else { 0. };
                self.peak = self.peak.max(x.abs());
                let y = b.run(ear, a.run(head, x as f64));
                self.energy += y * y * sides;
            }
            self.frames += 1;
            if self.frames == self.step {
                self.steps.push(self.energy / self.step as f64);
                (self.frames, self.energy) = (0, 0.);
            }
        }
    }

    fn read(&self) -> Option<(f32, f32)> {
        // Pieces of 0.4 s, one every 0.1 s.
        let pieces: Vec<f64> = self.steps.windows(4).map(|w| w.iter().sum::<f64>() / 4.).collect();
        let mean = |over: f64| {
            let (sum, count) = pieces.iter().filter(|&&p| p > over).fold((0., 0), |(s, n), p| (s + p, n + 1));
            (count > 0).then(|| sum / count as f64)
        };
        let energy = |level: f64| 10f64.powf((level + 0.691) / 10.);
        // Silence does not count, nor what is far quieter than the rest.
        let loud = mean((mean(energy(-70.))? / 10.).max(energy(-70.)))?;
        Some(((10. * loud.log10() - 0.691) as f32, 20. * self.peak.log10()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, channels: usize, secs: f32, level: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .flat_map(|n| {
                let x = (std::f64::consts::TAU * 997. * n as f64 / rate as f64).sin() as f32 * level;
                std::iter::repeat_n(x, channels)
            })
            .collect()
    }

    #[test]
    fn a_tone_is_as_loud_as_the_standard_says() {
        // 997 Hz in one of two channels at full scale reads -3.01, in both of them 0.
        for rate in [44_100, 48_000, 96_000] {
            for (channels, expected) in [(1, 0.), (2, 0.)] {
                let mut meter = Meter::new(rate, channels);
                meter.push(&tone(rate, channels, 5., 1.));
                let (level, peak) = meter.read().unwrap();
                assert!((level - expected).abs() < 0.1 && peak.abs() < 0.01, "{rate} {channels}: {level} {peak}");
            }
        }
    }

    #[test]
    fn silence_and_quiet_parts_do_not_count() {
        let mut meter = Meter::new(48_000, 2);
        meter.push(&tone(48_000, 2, 10., 0.1));
        let alone = meter.read().unwrap();
        assert!((alone.0 + 20.).abs() < 0.1 && (alone.1 + 20.).abs() < 0.1, "{alone:?}");
        meter.push(&tone(48_000, 2, 20., 0.));
        meter.push(&tone(48_000, 2, 20., 0.001));
        let (level, _) = meter.read().unwrap();
        assert!((level - alone.0).abs() < 0.2, "{level}");
        let mut meter = Meter::new(48_000, 2);
        meter.push(&tone(48_000, 2, 5., 0.));
        assert!(meter.read().is_none());
        // Shorter than one piece.
        let mut meter = Meter::new(48_000, 2);
        meter.push(&tone(48_000, 2, 0.3, 1.));
        assert!(meter.read().is_none());
    }
}
