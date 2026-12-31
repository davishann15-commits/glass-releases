//! Speech that is played faster or slower and keeps its pitch.

/// Lays short pieces of the sound over each other, closer together or further apart than they were. Each
/// piece begins where it goes on best from the one before it, so no seam is heard.
pub(crate) struct Stretch {
    channels: usize,
    speed: f64,
    /// Frames of one piece, and how far the best place for it is looked for.
    piece: usize,
    reach: usize,
    /// What came in and is still needed, and where in it the next piece should begin.
    held: Vec<f32>,
    at: f64,
    /// How the last piece went on in the song.
    next: Vec<f32>,
}

impl Stretch {
    pub(crate) fn new(rate: u32, channels: usize, speed: f64) -> Self {
        let frames = |ms: usize| (rate as usize * ms / 1000).max(8);
        Self { channels, speed, piece: frames(18), reach: frames(9), held: Vec::new(), at: 0., next: Vec::new() }
    }

    /// Takes `samples` and adds what they become to `out`.
    pub(crate) fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        self.held.extend_from_slice(samples);
        self.run(out)
    }

    /// The end of the song: what is still held comes out too.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) {
        let quiet = (2 * self.piece + 2 * self.reach) * self.channels;
        self.held.resize(self.held.len() + quiet, 0.);
        self.run(out);
        self.held.clear();
        self.next.clear();
        self.at = 0.
    }

    fn run(&mut self, out: &mut Vec<f32>) {
        let (n, ch) = (self.piece, self.channels);
        loop {
            let wanted = self.at as usize;
            if (wanted + self.reach + 2 * n) * ch > self.held.len() {
                break;
            }
            let from = if self.next.is_empty() { wanted } else { self.best(wanted) } * ch;
            let piece = &self.held[from..from + n * ch];
            if self.next.is_empty() {
                out.extend_from_slice(piece)
            } else {
                for (i, (new, old)) in piece.iter().zip(&self.next).enumerate() {
                    let t = (i / ch) as f32 / n as f32;
                    out.push(old + (new - old) * t)
                }
            }
            self.next.clear();
            self.next.extend_from_slice(&self.held[from + n * ch..from + 2 * n * ch]);
            self.at += n as f64 * self.speed;
            // What lies too far back to be looked at again.
            let done = (self.at as usize).saturating_sub(self.reach).min(self.held.len() / ch);
            self.held.drain(..done * ch);
            self.at -= done as f64
        }
    }

    /// The place near `wanted` that is most like how the last piece went on.
    fn best(&self, wanted: usize) -> usize {
        const STEP: usize = 4;
        let ch = self.channels;
        let alike = |from: usize| {
            let (mut both, mut size) = (0., 1e-6);
            for i in (0..self.piece).step_by(STEP) {
                let (a, b) = (self.held[(from + i) * ch], self.next[i * ch]);
                both += a * b;
                size += a * a
            }
            both / f32::sqrt(size)
        };
        let find = |places: &mut dyn Iterator<Item = usize>| places.map(|p| (p, alike(p))).fold((wanted, f32::MIN), |best, p| if p.1 > best.1 { p } else { best }).0;
        let low = wanted.saturating_sub(self.reach);
        let near = find(&mut (low..=wanted + self.reach).step_by(STEP));
        find(&mut (near.saturating_sub(STEP - 1).max(low)..=(near + STEP - 1).min(wanted + self.reach)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    #[test]
    fn speech_keeps_its_pitch_at_any_speed() {
        let tone: Vec<f32> = (0..RATE as usize * 4).flat_map(|n| [(n as f32 * std::f32::consts::TAU * 200. / RATE as f32).sin() * 0.5; 2]).collect();
        for speed in [0.5, 0.8, 1.2, 1.5, 2., 3.] {
            let mut s = Stretch::new(RATE, 2, speed);
            let mut out = Vec::new();
            for part in tone.chunks(8820) {
                s.push(part, &mut out)
            }
            s.finish(&mut out);
            let frames = out.len() / 2;
            let wanted = RATE as f64 * 4. / speed;
            assert!((frames as f64 - wanted).abs() < RATE as f64 * 0.08, "{speed}: {frames} frames instead of {wanted}");
            let left: Vec<f32> = out.chunks_exact(2).map(|f| f[0]).collect();
            let inner = &left[4000..frames - 6000];
            let ups = inner.windows(2).filter(|w| w[0] < 0. && w[1] >= 0.).count();
            let pitch = ups as f32 * RATE as f32 / inner.len() as f32;
            assert!((pitch - 200.).abs() < 4., "{speed}: {pitch} Hz");
            // A tone of this size moves by 0.0143 at most from one sample to the next.
            let jump = inner.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
            assert!(jump < 0.03, "{speed}: a jump of {jump}");
            let loud = inner.chunks(441).map(|c| c.iter().fold(0f32, |m, x| m.max(x.abs()))).fold(f32::MAX, f32::min);
            assert!(loud > 0.4, "{speed}: it gets as quiet as {loud}");
        }
    }
}
