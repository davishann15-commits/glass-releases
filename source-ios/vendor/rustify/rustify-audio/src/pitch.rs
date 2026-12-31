//! Moves a song into another key without changing its speed, and plays it at another speed in its key.
//!
//! The way it works comes from Signalsmith Stretch by Geraint Luff (MIT License, Copyright (c) 2022
//! Geraint Luff / Signalsmith Audio Ltd.): the peaks of the spectrum go to their new places, what
//! lies around a peak moves along with it, and the phase of every bin follows from the frame before
//! and from the bins next to it. This one only does what a player needs: a song may start anywhere,
//! and its speed may change while it plays.
use crate::mix::Tempo;
use symphonia::core::dsp::{complex::Complex, fft::Fft};

/// From one frame to the next. Four of them overlap.
const HOP_SECS: f32 = 0.03;
const OVERLAP: usize = 4;
/// What lies above this has no pitch anyone could name, so it moves as a whole. Voices keep their air.
const TONAL_HZ: f32 = 8000.;
const FLOOR: f32 = 1e-15;
const ZERO: Complex = Complex { re: 0., im: 0. };

/// `a` turned back by `b`.
fn unturn(a: Complex, b: Complex) -> Complex {
    a * b.conj()
}
fn energy(a: Complex) -> f32 {
    a.re * a.re + a.im * a.im
}
/// Between two bins. Outside of the spectrum there is silence.
fn between(bins: &[Complex], at: f32) -> Complex {
    let low = at.floor();
    let get = |n: i32| usize::try_from(n).ok().and_then(|n| bins.get(n)).copied().unwrap_or(ZERO);
    let (a, b) = (get(low as i32), get(low as i32 + 1));
    a + (b - a) * (at - low)
}

#[derive(Clone, Copy, Default)]
struct Guess {
    energy: f32,
    input: Complex,
}
impl Guess {
    fn turned(&self, mut phase: Complex) -> Complex {
        let mut size = energy(phase);
        if size <= FLOOR {
            phase = self.input;
            size = energy(phase) + FLOOR
        }
        phase * (self.energy / size).sqrt()
    }
}

/// One channel, all by bin.
struct Lane {
    input: Vec<Complex>,
    before: Vec<Complex>,
    output: Vec<Complex>,
    energy: Vec<f32>,
    guess: Vec<Guess>,
}

pub(crate) struct Pitch {
    factor: f32,
    /// Where the tonal part ends, in bins.
    tonal: f32,
    block: usize,
    hop: usize,
    fft: Fft,
    window: Vec<f32>,
    /// How far a tone in the middle of each bin turns from one frame to the next.
    turn: Vec<Complex>,
    /// Left and right are the two parts of one number, so one transform does both. The first of them
    /// is the frame `held` of the song.
    input: Vec<Complex>,
    held: i64,
    /// The middle of the next frame in the song, and where the last one began.
    middle: f64,
    last: Option<i64>,
    /// How fast the song goes by, counted from the first frame that is heard plus this many.
    tempo: (Tempo, u64),
    tail: Vec<Complex>,
    work: Vec<Complex>,
    lanes: Vec<Lane>,
    energy: Vec<f32>,
    smooth: Vec<f32>,
    /// Where the peaks are and where they go.
    peaks: Vec<(f32, f32)>,
    /// Where each bin comes from, and how fast that place moves.
    map: Vec<(f32, f32)>,
    ready: std::collections::VecDeque<Complex>,
    /// What nobody hears at the beginning, and how many frames of the output are still to be left out
    /// for that and until it is in step with the input.
    lead: usize,
    drop: usize,
    /// Frames that are done, left out or not.
    given: u64,
    over: bool,
}

impl Pitch {
    /// The first `lead` frames that come out are not heard. With them the song sounds from its first
    /// frame on as if it had been playing before.
    pub(crate) fn new(semitones: f32, rate: u32, channels: usize, lead: usize) -> Self {
        let hop = ((rate as f32 * HOP_SECS) as usize).max(16);
        let block = hop * OVERLAP;
        let size = block.next_power_of_two();
        let bins = size / 2;
        let factor = (semitones / 12.).exp2();
        let lane = || Lane {
            input: vec![ZERO; bins],
            before: vec![ZERO; bins],
            output: vec![ZERO; bins],
            energy: vec![0.; bins],
            guess: vec![Default::default(); bins],
        };
        Self {
            factor,
            tonal: TONAL_HZ / factor.sqrt() * size as f32 / rate.max(1) as f32,
            block,
            hop,
            fft: Fft::new(size),
            window: window(block, hop),
            turn: (0..bins)
                .map(|b| {
                    let (im, re) = (std::f64::consts::TAU * (b * hop % size) as f64 / size as f64).sin_cos();
                    Complex::new(re as f32, im as f32)
                })
                .collect(),
            input: vec![ZERO; 2 * block],
            held: -2 * block as i64,
            middle: hop as f64 - (block / 2) as f64,
            last: None,
            tempo: (Tempo::normal(0), 0),
            tail: vec![ZERO; block],
            work: vec![ZERO; size],
            lanes: (0..channels.clamp(1, 2)).map(|_| lane()).collect(),
            energy: vec![0.; bins],
            smooth: vec![0.; bins],
            peaks: Vec::with_capacity(bins / 2),
            map: vec![(0., 1.); bins],
            ready: Default::default(),
            lead,
            drop: block - hop + lead,
            given: 0,
            over: false,
        }
    }
    /// Lets the song go by as fast as in `tempo`, which is `played` frames old when it is heard first.
    pub(crate) fn paced(mut self, tempo: Tempo, played: u64) -> Self {
        self.tempo = (tempo, played);
        self.middle *= self.pace();
        self
    }
    /// How fast it goes by from the middle of the next frame to that of the one after it.
    fn pace(&self) -> f64 {
        let to_come = (self.given as usize + self.hop + self.hop / 2).saturating_sub(self.block / 2 + self.lead);
        self.tempo.0.pace(self.tempo.1 + to_come as u64)
    }

    /// How many frames are best to come in first, see [`Self::new`].
    pub(crate) fn lead(rate: u32) -> u64 {
        (rate as f32 * HOP_SECS * (OVERLAP + 1) as f32) as u64
    }
    /// Frames that wait to be read.
    pub(crate) fn ready(&self) -> usize {
        self.ready.len()
    }

    /// Takes what comes next in `channels` interleaved. Only the first two are different.
    pub(crate) fn write(&mut self, samples: &[f32], channels: usize) {
        let stereo = self.lanes.len() > 1;
        for frame in samples.chunks_exact(channels) {
            self.push(Complex::new(frame[0], if stereo { frame[1] } else { 0. }))
        }
    }
    /// Writes up to `most` samples to `out`, in as many channels as it was given.
    pub(crate) fn read(&mut self, out: &mut Vec<f32>, most: usize, channels: usize) {
        let stereo = self.lanes.len() > 1;
        for frame in self.ready.drain(..(most / channels).min(self.ready.len())) {
            out.extend((0..channels).map(|c| if stereo && c % 2 == 1 { frame.im } else { frame.re }))
        }
    }
    /// The song is over: lets out what is still inside, and not a frame more than belongs to it.
    pub(crate) fn finish(&mut self) {
        if std::mem::replace(&mut self.over, true) {
            return;
        }
        let ahead = (self.held + self.input.len() as i64) as f64 - self.middle;
        let end = self.given + (ahead / self.pace() + (self.block / 2) as f64).round().max(0.) as u64;
        while self.given < end {
            self.push(ZERO)
        }
        self.ready.truncate(self.ready.len().saturating_sub((self.given - end) as usize))
    }

    fn push(&mut self, frame: Complex) {
        self.input.push(frame);
        let half = (self.block / 2) as i64;
        let from = self.middle.round() as i64 - half;
        if self.held + (self.input.len() as i64) < from + self.block as i64 {
            return;
        }
        // Phases go on by what the song does in the time of a hop. At its own speed that is from the
        // frame before to this one, and else one more look tells it.
        let back = from - self.hop as i64;
        if self.last != Some(back) {
            self.look(back);
            for lane in &mut self.lanes {
                std::mem::swap(&mut lane.before, &mut lane.input)
            }
        }
        self.look(from);
        self.last = Some(from);
        self.frame();
        self.middle += self.hop as f64 * self.pace();
        let done = (self.middle.round() as i64 - half - self.hop as i64 - self.held).clamp(0, self.input.len() as i64);
        self.input.drain(..done as usize);
        self.held += done;
        let skipped = self.drop.min(self.hop);
        self.drop -= skipped;
        self.given += self.hop as u64;
        self.ready.extend(&self.tail[skipped..self.hop]);
        self.tail.copy_within(self.hop.., 0);
        self.tail[self.block - self.hop..].fill(ZERO)
    }

    /// The middle of a frame is where phases count from. Neighbors turn little that way, and what
    /// lies between them can be told.
    fn place(&self, n: usize) -> usize {
        (n + self.work.len() - self.block / 2) % self.work.len()
    }
    /// Takes the frame of the song that begins at `from` apart.
    fn look(&mut self, from: i64) {
        let (size, bins) = (self.work.len(), self.work.len() / 2);
        let from = (from - self.held).max(0) as usize;
        self.work.fill(ZERO);
        for n in 0..self.block {
            let to = self.place(n);
            self.work[to] = self.input[from + n] * self.window[n]
        }
        self.fft.fft_inplace(&mut self.work);
        for b in 0..bins {
            let (x, y) = (self.work[b], self.work[(size - b) % size].conj());
            self.lanes[0].input[b] = (x + y) * 0.5;
            if let Some(right) = self.lanes.get_mut(1) {
                let d = (x - y) * 0.5;
                right.input[b] = Complex::new(d.im, -d.re)
            }
        }
    }

    fn frame(&mut self) {
        let (size, bins) = (self.work.len(), self.work.len() / 2);
        self.find_peaks();
        self.draw_map();
        self.predict();
        for b in 0..bins {
            let left = self.lanes[0].output[b];
            let right = self.lanes.get(1).map_or(ZERO, |l| l.output[b]);
            self.work[b] = Complex::new(left.re - right.im, left.im + right.re);
            self.work[(size - b) % size] = Complex::new(left.re + right.im, right.re - left.im)
        }
        self.work[0] = Complex::new(self.lanes[0].output[0].re, self.lanes.get(1).map_or(0., |l| l.output[0].re));
        self.work[bins] = ZERO;
        self.fft.ifft_inplace(&mut self.work);
        for n in 0..self.block {
            let from = self.place(n);
            self.tail[n] += self.work[from] * self.window[n]
        }
    }

    /// Steps from one frame to the next, in bins.
    fn spread(&self) -> f32 {
        self.work.len() as f32 / self.hop as f32
    }

    /// A peak is where there is more than around it, over all channels together.
    fn find_peaks(&mut self) {
        self.energy.fill(0.);
        for lane in &mut self.lanes {
            for ((e, x), sum) in lane.energy.iter_mut().zip(&lane.input).zip(&mut self.energy) {
                *e = energy(*x);
                *sum += *e
            }
        }
        self.smooth.copy_from_slice(&self.energy);
        let slew = 1. / (1. + self.spread() * 0.5);
        let mut e = 0.;
        for _ in 0..2 {
            for s in self.smooth.iter_mut().rev() {
                e += (*s - e) * slew;
                *s = e
            }
            for s in self.smooth.iter_mut() {
                e += (*s - e) * slew;
                *s = e
            }
        }
        self.peaks.clear();
        let (mut at, mut sum) = (0., 0.);
        for (b, (e, s)) in self.energy.iter().zip(&self.smooth).enumerate() {
            if e > s {
                at += b as f32 * e;
                sum += e
            }
            if sum > 0. && (e <= s || b + 1 == self.energy.len()) {
                let from = at / sum;
                let to = if from > self.tonal { from + (self.factor - 1.) * self.tonal } else { from * self.factor };
                self.peaks.push((from, to));
                (at, sum) = (0., 0.)
            }
        }
    }

    /// Around a peak the spectrum moves as it is, and between two of them it is stretched.
    fn draw_map(&mut self) {
        let bins = self.map.len();
        let (Some(&first), Some(&last)) = (self.peaks.first(), self.peaks.last()) else {
            self.map.iter_mut().enumerate().for_each(|(b, m)| *m = (b as f32, 1.));
            return;
        };
        let place = |x: f32| (x.ceil().max(0.) as usize).min(bins);
        for b in 0..place(first.1) {
            self.map[b] = (b as f32 + first.0 - first.1, 1.)
        }
        for pair in self.peaks.windows(2) {
            let ((from, to), (next_from, next_to)) = (pair[0], pair[1]);
            let step = 1. / (next_to - to);
            let (offset, change) = (from - to, next_from - next_to - from + to);
            for b in place(to)..place(next_to) {
                let r = (b as f32 - to) * step;
                self.map[b] = (b as f32 + offset + r * r * (3. - 2. * r) * change, 1. + 6. * r * (1. - r) * change * step)
            }
        }
        for b in place(last.1)..bins {
            self.map[b] = (b as f32 + last.0 - last.1, 1.)
        }
    }

    fn predict(&mut self) {
        let bins = self.map.len();
        // As a tone would go on from the frame before.
        for lane in &mut self.lanes {
            for (before, turn) in lane.before.iter_mut().zip(&self.turn) {
                *before = *before * *turn
            }
            for b in 0..bins {
                let (from, slope) = self.map[b];
                let low = from.floor();
                let e = |n: f32| if n < 0. { 0. } else { lane.energy.get(n as usize).copied().unwrap_or(0.) };
                let loud = (e(low) + (e(low + 1.) - e(low)) * (from - low)) * slope.max(0.);
                let input = between(&lane.input, from);
                let twist = unturn(input, between(&lane.before, from));
                let old = std::mem::replace(&mut lane.guess[b], Guess { energy: loud, input }).energy;
                lane.output[b] = lane.output[b] * self.turn[b] * twist * (1. / (old.max(loud) + FLOOR))
            }
        }
        // And as it fits to the bins around it, near and a little further away. The loudest channel
        // leads, so the stereo image stays.
        let far = (self.spread().round() as usize).max(1);
        for b in 0..bins {
            let lead = (1..self.lanes.len()).fold(0, |best, c| if self.lanes[c].guess[b].energy > self.lanes[best].guess[b].energy { c } else { best });
            let lane = &self.lanes[lead];
            let guess = lane.guess[b];
            let from = self.map[b].0;
            let mut phase = ZERO;
            for step in [1, far] {
                if b >= step {
                    phase += lane.output[b - step] * unturn(guess.input, between(&lane.input, from - step as f32))
                }
                if b + step < bins {
                    let up = between(&lane.input, self.map[b + step].0 - step as f32);
                    phase += unturn(lane.output[b + step], unturn(lane.guess[b + step].input, up))
                }
            }
            let out = guess.turned(phase);
            for (c, lane) in self.lanes.iter_mut().enumerate() {
                lane.output[b] = if c == lead { out } else { lane.guess[b].turned(out * unturn(lane.guess[b].input, guess.input)) }
            }
        }
        for lane in &mut self.lanes {
            std::mem::swap(&mut lane.before, &mut lane.input)
        }
    }
}

/// Used twice, before and after. All frames together then add up to one.
fn window(block: usize, hop: usize) -> Vec<f32> {
    // A Kaiser window as wide as the overlap allows.
    let wide = OVERLAP as f64 + 8. / ((OVERLAP as f64 + 3.) * (OVERLAP as f64 + 3.));
    let beta = std::f64::consts::PI * (wide * wide / 4. - 1.).sqrt();
    let bessel = |x: f64| {
        let (mut sum, mut term, mut k) = (1., 1., 1.);
        while term > sum * 1e-12 {
            term *= (x / (2. * k)) * (x / (2. * k));
            sum += term;
            k += 1.
        }
        sum
    };
    let shape: Vec<f64> = (0..block)
        .map(|n| {
            let r = (2 * n + 1) as f64 / block as f64 - 1.;
            bessel(beta * (1. - r * r).sqrt())
        })
        .collect();
    (0..block)
        .map(|n| {
            let sum: f64 = shape[n % hop..].iter().step_by(hop).map(|w| w * w).sum();
            (shape[n] / sum.sqrt()) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn shift(song: &[f32], channels: usize, semitones: f32, lead: usize) -> Vec<f32> {
        run(song, channels, Pitch::new(semitones, RATE, channels, lead))
    }
    /// Runs a song through in pieces of odd sizes.
    fn run(song: &[f32], channels: usize, mut pitch: Pitch) -> Vec<f32> {
        let mut out = Vec::new();
        for piece in song.chunks(1000 * channels + channels) {
            pitch.write(piece, channels);
            pitch.read(&mut out, usize::MAX, channels)
        }
        pitch.finish();
        pitch.read(&mut out, usize::MAX, channels);
        out
    }
    fn tone(hz: f32, secs: f32) -> Vec<f32> {
        (0..(RATE as f32 * secs) as usize).map(|n| (n as f64 * std::f64::consts::TAU * hz as f64 / RATE as f64).sin() as f32 * 0.5).collect()
    }
    /// How much of a frequency there is, as the height of a sine.
    fn part(x: &[f32], hz: f32) -> f32 {
        let x_len = x.len();
        let sum = x.iter().enumerate().fold((0., 0.), |(re, im), (n, x)| {
            let (sin, cos) = (n as f64 * std::f64::consts::TAU * hz as f64 / RATE as f64).sin_cos();
            // The ends are faded, or a tone next to it would count as well.
            let x = *x as f64 * (1. - (n as f64 * std::f64::consts::TAU / x_len as f64).cos());
            (re + x * cos, im + x * sin)
        });
        (sum.0.hypot(sum.1) * 2. / x_len as f64) as f32
    }

    #[test]
    fn it_does_nothing_to_the_key_it_is_in() {
        let song: Vec<f32> = (0..RATE as usize).map(|n| ((n * n) as f32 * 1e-6).sin() * 0.4).collect();
        let out = shift(&song, 1, 0., 0);
        assert_eq!(out.len(), song.len());
        let worst = song.iter().zip(&out).map(|(a, b)| (a - b).abs()).fold(0., f32::max);
        assert!(worst < 0.01, "{worst}");
    }
    #[test]
    fn a_tone_goes_where_it_should_and_stays_as_loud() {
        for semitones in [-12., -5., -1., 1., 3., 7., 12.] {
            for hz in [110., 440., 2200.] {
                let out = shift(&tone(hz, 2.), 1, semitones, 0);
                let middle = &out[RATE as usize / 2..RATE as usize * 3 / 2];
                // Up to two cents off, which nobody hears.
                let goal = hz * (semitones / 12f32).exp2();
                let there = (-20..=20).map(|n| part(middle, goal * (n as f32 / 12_000.).exp2())).fold(0., f32::max);
                assert!((there - 0.5).abs() < 0.06, "{hz} Hz by {semitones}: {there}");
                assert!(part(middle, hz) < 0.02);
            }
        }
    }
    #[test]
    fn a_song_gets_faster_and_keeps_its_key() {
        for pace in [0.5, 0.8, 1.1, 1.25, 2.] {
            let tempo = Tempo::steady(0, pace);
            for hz in [110., 2200., 12_000.] {
                let out = run(&tone(hz, 3.), 1, Pitch::new(0., RATE, 1, 0).paced(tempo, 0));
                assert!((out.len() as f32 - RATE as f32 * 3. / pace).abs() < 3., "{pace}: {} frames", out.len());
                let there = part(&out[RATE as usize / 3..RATE as usize * 6 / 5], hz);
                assert!((there - 0.5).abs() < 0.03, "{hz} Hz at {pace}: {there}");
            }
            // Beats come where they belong, and stay sharp.
            let mut song = vec![0.; RATE as usize * 3];
            for beat in 0..6 {
                for n in 0..400 {
                    song[beat * RATE as usize / 2 + 5000 + n] = ((n * n) as f32 * 0.02).sin() * 0.6 * (-(n as f32) / 80.).exp()
                }
            }
            let out = run(&song, 1, Pitch::new(0., RATE, 1, 0).paced(tempo, 0));
            let half = (RATE as f32 / 2. / pace) as usize;
            for beat in 1..5 {
                let at = ((beat * RATE as usize / 2 + 5000) as f32 / pace) as usize;
                let energy = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>();
                let near = energy(&out[at - 700..at + 1200]) / energy(&out[at - half / 3..at + half / 2]);
                assert!(near > 0.75, "beat {beat} at {pace}: {near}");
            }
        }
        // In another key as well, and with a lead that nobody hears.
        let tempo = Tempo::steady(0, 1.25);
        let out = run(&tone(440., 3.), 1, Pitch::new(2., RATE, 1, 6000).paced(tempo, 0));
        assert!((out.len() as f32 - RATE as f32 * 3. / 1.25 + 6000.).abs() < 3.);
        assert!(out[..200].iter().any(|x| *x > 0.35) && part(&out[..RATE as usize], 440. * (2f32 / 12.).exp2()) > 0.4);
    }
    #[test]
    fn the_speed_may_glide() {
        // One second as fast as another song, and then back within eight.
        let tempo = Tempo::matched(0, 1., [1.2, 0.9], RATE as u64, RATE);
        let out = run(&tone(440., 12.), 1, Pitch::new(0., RATE, 1, 0).paced(tempo, 0));
        let wanted = tempo.frames_until(0, RATE as f64 * 12., RATE as usize * 20);
        assert!(out.len().abs_diff(wanted) < 40, "{} instead of {wanted}", out.len());
        for second in 1..11 {
            let there = part(&out[second * RATE as usize..][..RATE as usize], 440.);
            assert!((there - 0.5).abs() < 0.03, "second {second}: {there}");
        }
    }
    #[test]
    fn a_beat_stays_sharp_and_in_its_place() {
        let half = RATE as usize / 2;
        let mut song = vec![0.; half * 6];
        for beat in 0..6 {
            for n in 0..400 {
                song[beat * half + 5000 + n] = ((n * n) as f32 * 0.02).sin() * 0.6 * (-(n as f32) / 80.).exp()
            }
        }
        for semitones in [-5., -2., 2., 5.] {
            let out = shift(&song, 1, semitones, 0);
            assert_eq!(out.len(), song.len());
            for beat in 1..5 {
                let around = &out[beat * half..][..half];
                let all: f32 = around.iter().map(|x| x * x).sum();
                let near: f32 = around[5000 - 450..5000 + 900].iter().map(|x| x * x).sum();
                assert!(near > all * 0.75, "beat {beat} by {semitones}: {}", near / all);
            }
        }
    }
    #[test]
    fn both_sides_stay_apart_and_a_lead_is_left_out() {
        let (left, right) = (tone(300., 2.), tone(500., 2.));
        let song: Vec<f32> = left.iter().zip(&right).flat_map(|(l, r)| [*l, *r]).collect();
        let lead = Pitch::lead(RATE) as usize;
        let out = shift(&song, 2, 4., lead);
        assert_eq!(out.len(), song.len() - lead * 2);
        let up = (4f32 / 12.).exp2();
        for (side, own, other) in [(0, 300., 500.), (1, 500., 300.)] {
            let one: Vec<f32> = out.iter().skip(side).step_by(2).copied().collect();
            // It is there from the first frame, as if the song had been played before.
            let first = &one[..RATE as usize / 5];
            assert!(first[..200].iter().any(|x| *x > 0.35), "it does not fade in");
            assert!(part(first, own * up) > 0.4 && part(first, other * up) < 0.03);
        }
    }
}
