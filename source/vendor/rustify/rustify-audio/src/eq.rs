//! Gain staging and the filter bank shared by buffered and streaming output.
use crate::spectrum::Tap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const EQ_BANDS: usize = 6;
pub const EQ_FREQUENCIES: [f32; EQ_BANDS] = [60., 150., 400., 1000., 2400., 15000.];
pub const EQ_MAX_DB: f32 = 6.;
pub const PRO_FREQ: [f32; 12] = [
    30., 60., 95., 150., 250., 400., 630., 1000., 2400., 4800., 8000., 15000.,
];
pub const BASIC: [usize; 6] = [1, 3, 5, 7, 8, 11];
const Q: f64 = 1.15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EqEffect {
    #[default]
    None,
    Underwater,
    UnderwaterWave,
    LoFi,
    Telephone,
    Echo,
    Chorus,
    Reverb,
}

impl EqEffect {
    /// Stable order used by the UI and persisted settings.
    pub const ALL: [EqEffect; 8] = [
        EqEffect::None,
        EqEffect::Underwater,
        EqEffect::UnderwaterWave,
        EqEffect::LoFi,
        EqEffect::Telephone,
        EqEffect::Echo,
        EqEffect::Chorus,
        EqEffect::Reverb,
    ];
    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(EqEffect::None)
    }
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|e| *e == self).unwrap_or(0)
    }
    pub fn label(self) -> &'static str {
        match self {
            EqEffect::None => "None",
            EqEffect::Underwater => "Underwater",
            EqEffect::UnderwaterWave => "Underwater Wave",
            EqEffect::LoFi => "Lo-Fi",
            EqEffect::Telephone => "Telephone",
            EqEffect::Echo => "Echo",
            EqEffect::Chorus => "Chorus",
            EqEffect::Reverb => "Reverb",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EqConfig {
    pub enabled: bool,
    pub gains: [f32; 12],
    /// None enables automatic headroom. Some(0) leaves the level unchanged.
    pub preamp: Option<f32>,
    /// How far songs are turned down before they come here, in dB. Automatic headroom takes only what
    /// is missing beyond that, and the limiter the few peaks of songs with less room.
    pub room: f32,
    pub effect: EqEffect,
}

fn finite(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.
    }
}

impl EqConfig {
    pub fn basic(enabled: bool, gains: [f32; 6]) -> Self {
        let mut cfg = Self {
            enabled,
            preamp: Some(0.),
            ..Default::default()
        };
        for (i, g) in BASIC.into_iter().zip(gains) {
            cfg.gains[i] = g;
        }
        cfg
    }
    fn sanitized(mut self) -> Self {
        self.gains = self.gains.map(|v| finite(v).clamp(-EQ_MAX_DB, EQ_MAX_DB));
        self.preamp = self.preamp.map(|v| finite(v).clamp(-18., 6.));
        self.room = finite(self.room).clamp(0., 18.);
        self
    }
    // Squared magnitude of the same cascade used for playback. Compute off
    // the audio thread, including overlap and frequency warping near Nyquist.
    pub fn preamp_db(&self, fs: f32) -> f32 {
        let cfg = self.sanitized();
        if let Some(db) = cfg.preamp {
            return db;
        }
        if !cfg.gains.iter().any(|g| *g > 0.) {
            return 0.;
        }
        let response = self.response(fs);
        let fs = fs.max(1000.) as f64;
        let mut peak = 1f64;
        let step = (fs * 0.49 / 15.).powf(1. / 512.);
        let mut freq = 15.;
        for _ in 0..=512 {
            let mag = response(freq);
            peak = peak.max(mag);
            freq *= step;
        }
        (cfg.room - (100. * peak.log10()).ceil() as f32 / 10.).min(0.)
    }
    fn response(&self, fs: f32) -> impl Fn(f64) -> f64 {
        let cfg = self.sanitized();
        let fs = fs.max(1000.) as f64;
        let bands: [_; 12] = std::array::from_fn(|i| {
            let w = std::f64::consts::TAU * (PRO_FREQ[i] as f64 / fs).min(0.45);
            (
                w.cos(),
                (w.sin() / (2. * Q)).powi(2),
                10f64.powf(cfg.gains[i] as f64 / 20.),
            )
        });
        move |freq| {
            let (s, c) = (std::f64::consts::TAU * freq / fs).sin_cos();
            let mut mag = 1.;
            for &(cw, alpha, a2) in &bands {
                if a2 == 1. {
                    continue;
                }
                let u = (c - cw).powi(2);
                let v = s * s * alpha;
                mag *= (u + v * a2) / (u + v / a2);
            }
            mag
        }
    }

    /// Steady-state small-signal response after gain compensation, before volume.
    pub fn response_db(&self, fs: f32, frequencies: &[f32], output: &mut [f32]) {
        let mag = self.response(fs);
        let trim = self.preamp_db(fs);
        for (&freq, y) in frequencies.iter().zip(output.iter_mut()) {
            *y = trim + 10. * mag((freq as f64).min(fs as f64 * 0.5)).log10() as f32;
        }
    }
}

#[derive(Debug)]
pub struct EqShared {
    settings: Mutex<(EqConfig, f32)>,
    rate: AtomicU32,
    version: AtomicU64,
    pub(crate) tap: Tap,
    /// Glass's mono downmix: average all output channels into one.
    pub(crate) mono: std::sync::atomic::AtomicBool,
}
impl Default for EqShared {
    fn default() -> Self {
        Self::new()
    }
}
impl EqShared {
    pub fn new() -> Self {
        Self {
            settings: Mutex::new((EqConfig::default(), 0.)),
            rate: AtomicU32::new(48000),
            version: AtomicU64::new(1),
            tap: Tap::default(),
            mono: std::sync::atomic::AtomicBool::new(false),
        }
    }
    pub fn set(&self, enabled: bool, gains: &[f32; EQ_BANDS]) {
        self.configure(EqConfig::basic(enabled, *gains))
    }
    pub fn set_mono(&self, on: bool) {
        self.mono.store(on, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn configure(&self, cfg: EqConfig) {
        let mut guard = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = cfg.sanitized();
        *guard = (cfg, cfg.preamp_db(self.rate.load(Ordering::Relaxed) as f32));
        self.version.fetch_add(1, Ordering::Release);
    }
    pub fn preamp_db(&self) -> f32 {
        self.settings.lock().unwrap_or_else(|e| e.into_inner()).1
    }
    pub fn sample_rate(&self) -> u32 {
        self.rate.load(Ordering::Relaxed)
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}
impl Biquad {
    fn peaking(fs: f32, freq: f32, db: f32) -> Self {
        let w = std::f64::consts::TAU * (freq as f64 / fs as f64).min(0.45);
        let a = 10f64.powf(db as f64 / 40.);
        let alpha = w.sin() / (2. * Q);
        let norm = 1. / (1. + alpha / a);
        Self {
            b0: (1. + alpha * a) * norm,
            b1: -2. * w.cos() * norm,
            b2: (1. - alpha * a) * norm,
            a1: -2. * w.cos() * norm,
            a2: (1. - alpha / a) * norm,
        }
    }
    /// The two filters of ITU-R BS.1770, for any sample rate.
    pub(crate) fn hearing(fs: f64) -> [Self; 2] {
        let k = (std::f64::consts::PI * 1681.974450955533 / fs).tan();
        let (high, q) = (10f64.powf(3.999843853973347 / 20.), 0.7071752369554196);
        let band = high.powf(0.4996667741545416);
        let norm = 1. / (1. + k / q + k * k);
        let head = Self {
            b0: (high + band * k / q + k * k) * norm,
            b1: 2. * (k * k - high) * norm,
            b2: (high - band * k / q + k * k) * norm,
            a1: 2. * (k * k - 1.) * norm,
            a2: (1. - k / q + k * k) * norm,
        };
        let k = (std::f64::consts::PI * 38.13547087602444 / fs).tan();
        let q = 0.5003270373238773;
        let norm = 1. / (1. + k / q + k * k);
        let ear = Self { b0: 1., b1: -2., b2: 1., a1: 2. * (k * k - 1.) * norm, a2: (1. - k / q + k * k) * norm };
        [head, ear]
    }
    pub(crate) fn lowpass(fs: f32, freq: f32, q: f32) -> Self {
        let fs = fs.max(1000.) as f64;
        let w = std::f64::consts::TAU * (freq as f64 / fs).clamp(0.0001, 0.45);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2. * q.max(0.05) as f64);
        let norm = 1. / (1. + alpha);
        Self {
            b0: (1. - cos) * 0.5 * norm,
            b1: (1. - cos) * norm,
            b2: (1. - cos) * 0.5 * norm,
            a1: -2. * cos * norm,
            a2: (1. - alpha) * norm,
        }
    }
    pub(crate) fn highpass(fs: f32, freq: f32, q: f32) -> Self {
        let fs = fs.max(1000.) as f64;
        let w = std::f64::consts::TAU * (freq as f64 / fs).clamp(0.0001, 0.45);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2. * q.max(0.05) as f64);
        let norm = 1. / (1. + alpha);
        Self {
            b0: (1. + cos) * 0.5 * norm,
            b1: -(1. + cos) * norm,
            b2: (1. + cos) * 0.5 * norm,
            a1: -2. * cos * norm,
            a2: (1. - alpha) * norm,
        }
    }
}
#[derive(Default, Clone, Copy)]
pub(crate) struct State {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}
impl State {
    #[inline]
    pub(crate) fn run(&mut self, c: Biquad, x: f64) -> f64 {
        let y = c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        // Silence leaves numbers so small that the CPU takes 25 times as long for them.
        let y = if y.abs() < 1e-30 { 0. } else { y };
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

const WATER_STATIC_CUTOFF: f32 = 480.;
const WATER_WAVE_CUTOFF: f32 = 560.;
const WATER_LFO_HZ: f32 = 0.27;
const WATER_DEPTH: f32 = 0.24;
const CHORUS_LFO_HZ: f64 = 0.55;
const WATER_Q1: f32 = 1.08;
const WATER_Q2: f32 = 0.72;

#[derive(Default)]
struct DelayLine {
    buf: Vec<f32>,
    pos: usize,
}
impl DelayLine {
    fn new(max: usize) -> Self {
        Self {
            buf: vec![0.; max.max(4)],
            pos: 0,
        }
    }
    fn clear(&mut self) {
        self.buf.fill(0.);
        self.pos = 0;
    }
    /// Returns the sample written `delay` samples ago (1 = the last one).
    #[inline]
    fn read(&self, delay: f32) -> f32 {
        let len = self.buf.len();
        let delay = delay.clamp(1., (len - 1) as f32);
        let mut p = self.pos as f32 - delay;
        while p < 0. {
            p += len as f32;
        }
        let i0 = (p.floor() as usize) % len;
        let i1 = (i0 + 1) % len;
        let frac = p - p.floor();
        self.buf[i0] + (self.buf[i1] - self.buf[i0]) * frac
    }
    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.pos] = x;
        self.pos = (self.pos + 1) % self.buf.len();
    }
}

struct EffectChannel {
    states: [State; 4],
    echo: DelayLine,
    chorus: DelayLine,
    reverb: [DelayLine; 3],
    hold_n: u32,
    hold_v: f32,
}

pub(crate) struct EqRuntime {
    shared: Arc<EqShared>,
    version: u64,
    fs: f32,
    target: [f32; 12],
    current: [f32; 12],
    coeffs: [Biquad; 12],
    states: Vec<[State; 12]>,
    active: [usize; 12],
    count: usize,
    tick: u8,
    smooth: f32,
    enabled: bool,
    preamp: f32,
    target_amp: f32,
    ramp: f32,
    wanted_effect: EqEffect,
    active_effect: EqEffect,
    effect_mix: f32,
    effect_ramp: f32,
    fx_phase: f64,
    fx_coeffs: [Biquad; 4],
    fx_channels: Vec<EffectChannel>,
    lofi_period: u32,
    limit: f32,
    release: f32,
    capture: bool,
}
fn make_fx_channels(fs: f32, channels: usize) -> Vec<EffectChannel> {
    let echo_len = (fs * 0.30).ceil() as usize + 4;
    let chorus_len = (fs * 0.035).ceil() as usize + 4;
    let rev_len = |ms: f32| (fs * ms / 1000.).ceil() as usize + 4;
    (0..channels.max(1))
        .map(|_| EffectChannel {
            states: [State::default(); 4],
            echo: DelayLine::new(echo_len),
            chorus: DelayLine::new(chorus_len),
            reverb: [
                DelayLine::new(rev_len(29.7)),
                DelayLine::new(rev_len(37.1)),
                DelayLine::new(rev_len(41.1)),
            ],
            hold_n: 0,
            hold_v: 0.,
        })
        .collect()
}

impl EqRuntime {
    pub(crate) fn new(shared: Arc<EqShared>, fs: f32, channels: usize) -> Self {
        let fs = fs.max(1000.);
        let (cfg, db, version) = {
            let mut guard = shared.settings.lock().unwrap_or_else(|e| e.into_inner());
            shared.rate.store(fs as u32, Ordering::Relaxed);
            guard.1 = guard.0.preamp_db(fs);
            (
                guard.0,
                guard.1,
                shared.version.fetch_add(1, Ordering::Release) + 1,
            )
        };
        let target = if cfg.enabled { cfg.gains } else { [0.; 12] };
        let amp = if cfg.enabled {
            10f32.powf(db / 20.)
        } else {
            1.
        };
        let wanted_effect = if cfg.enabled {
            cfg.effect
        } else {
            EqEffect::None
        };
        let active_effect = wanted_effect;
        let effect_mix = if active_effect == EqEffect::None { 0. } else { 1. };
        let mut rt = Self {
            shared,
            version,
            fs,
            target,
            current: target,
            coeffs: [Biquad::default(); 12],
            states: vec![[State::default(); 12]; channels.max(1)],
            active: [0; 12],
            count: 0,
            tick: 0,
            smooth: 1. - (-32. / (0.009 * fs)).exp(),
            enabled: cfg.enabled,
            preamp: amp,
            target_amp: amp,
            ramp: 1. - (-1. / (0.009 * fs)).exp(),
            wanted_effect,
            active_effect,
            effect_mix,
            effect_ramp: 1. - (-1. / (0.045 * fs)).exp(),
            fx_phase: 0.,
            fx_coeffs: [Biquad::default(); 4],
            fx_channels: make_fx_channels(fs, channels),
            lofi_period: ((fs / 11025.).round() as u32).max(1),
            limit: 1.,
            release: 1. - (-1. / (0.100 * fs)).exp(),
            capture: false,
        };
        rt.update();
        rt.update_fx_coeffs();
        rt
    }
    pub(crate) fn begin_buffer(&mut self) {
        self.capture = self.shared.tap.requested();
        let ver = self.shared.version.load(Ordering::Acquire);
        if ver != self.version {
            // A concurrent UI edit can wait for the next buffer. Audio never waits.
            if let Ok(guard) = self.shared.settings.try_lock() {
                let (cfg, db) = *guard;
                self.enabled = cfg.enabled;
                self.target = if cfg.enabled { cfg.gains } else { [0.; 12] };
                self.target_amp = if cfg.enabled {
                    10f32.powf(db / 20.)
                } else {
                    1.
                };
                self.wanted_effect = if cfg.enabled {
                    cfg.effect
                } else {
                    EqEffect::None
                };
                self.version = ver;
            }
        }
    }
    fn update_fx_coeffs(&mut self) {
        let hi = self.fs * 0.45;
        match self.active_effect {
            EqEffect::Underwater => {
                self.fx_coeffs[0] =
                    Biquad::lowpass(self.fs, WATER_STATIC_CUTOFF.min(hi), WATER_Q1);
                self.fx_coeffs[1] = Biquad::lowpass(
                    self.fs,
                    (WATER_STATIC_CUTOFF * 1.45).min(hi),
                    WATER_Q2,
                );
            }
            EqEffect::UnderwaterWave => {
                let mult = 1. + WATER_DEPTH * self.fx_phase.sin() as f32;
                self.fx_coeffs[0] =
                    Biquad::lowpass(self.fs, (WATER_WAVE_CUTOFF * mult).min(hi), WATER_Q1);
                self.fx_coeffs[1] = Biquad::lowpass(
                    self.fs,
                    (WATER_WAVE_CUTOFF * 1.45 * mult).min(hi),
                    WATER_Q2,
                );
            }
            EqEffect::Telephone => {
                self.fx_coeffs[0] = Biquad::highpass(self.fs, 320., 0.75);
                self.fx_coeffs[1] = Biquad::lowpass(self.fs, 3200., 0.70);
            }
            EqEffect::LoFi => {
                self.fx_coeffs[0] = Biquad::lowpass(self.fs, 3400., 0.70);
            }
            EqEffect::None | EqEffect::Echo | EqEffect::Chorus | EqEffect::Reverb => {}
        }
    }
    fn reset_fx_states(&mut self) {
        self.fx_phase = 0.;
        for ch in &mut self.fx_channels {
            ch.states = [State::default(); 4];
            ch.echo.clear();
            ch.chorus.clear();
            for line in &mut ch.reverb {
                line.clear();
            }
            ch.hold_n = 0;
            ch.hold_v = 0.;
        }
    }
    fn update(&mut self) {
        self.count = 0;
        for i in 0..12 {
            let d = self.target[i] - self.current[i];
            self.current[i] = if d.abs() < 0.0005 {
                self.target[i]
            } else {
                self.current[i] + d * self.smooth
            };
            let g = self.current[i];
            if g.abs() < 0.0001 {
                for channel in &mut self.states {
                    channel[i] = State::default();
                }
            } else {
                self.active[self.count] = i;
                self.count += 1;
                self.coeffs[i] = Biquad::peaking(self.fs, PRO_FREQ[i], g);
            }
        }
    }
    #[inline]
    fn process(&mut self, channel: usize, x: f32) -> f32 {
        if channel == 0 {
            self.tick = (self.tick + 1) & 31;
            let d = self.target_amp - self.preamp;
            self.preamp = if d.abs() < 0.00005 {
                self.target_amp
            } else {
                self.preamp + d * self.ramp
            };
            if self.active_effect != self.wanted_effect {
                self.effect_mix += (0. - self.effect_mix) * self.effect_ramp;
                if self.effect_mix < 0.001 {
                    self.effect_mix = 0.;
                    self.active_effect = self.wanted_effect;
                    self.reset_fx_states();
                    self.update_fx_coeffs();
                }
            } else {
                let target = if self.active_effect == EqEffect::None {
                    0.
                } else {
                    1.
                };
                let de = target - self.effect_mix;
                self.effect_mix = if de.abs() < 0.0005 {
                    target
                } else {
                    self.effect_mix + de * self.effect_ramp
                };
            }
            let rate = match self.active_effect {
                EqEffect::UnderwaterWave => WATER_LFO_HZ as f64,
                EqEffect::Chorus => CHORUS_LFO_HZ,
                _ => 0.,
            };
            if rate > 0. {
                let tau = std::f64::consts::TAU;
                self.fx_phase += tau * rate / self.fs as f64;
                if self.fx_phase >= tau {
                    self.fx_phase -= tau;
                }
            }
            if self.tick == 0 {
                if self.current != self.target {
                    self.update();
                }
                if self.active_effect == EqEffect::UnderwaterWave {
                    self.update_fx_coeffs();
                }
            }
        }
        // A broken file can hold anything, and an effect would repeat it for good.
        let mut y = finite(x).clamp(-16., 16.) as f64;
        let states = &mut self.states[channel];
        for &i in &self.active[..self.count] {
            y = states[i].run(self.coeffs[i], y);
        }
        if self.effect_mix > 0.001 && self.active_effect != EqEffect::None {
            let dry = y as f32;
            let effect = self.active_effect;
            let fs = self.fs;
            let phase = self.fx_phase;
            let coeffs = self.fx_coeffs;
            let lofi_period = self.lofi_period;
            let wet = {
                let ch = &mut self.fx_channels[channel];
                match effect {
                    EqEffect::None => dry,
                    EqEffect::Underwater | EqEffect::UnderwaterWave => {
                        let a = ch.states[0].run(coeffs[0], dry as f64);
                        ch.states[1].run(coeffs[1], a) as f32
                    }
                    EqEffect::Telephone => {
                        let hp = ch.states[0].run(coeffs[0], dry as f64);
                        let lp = ch.states[1].run(coeffs[1], hp) as f32;
                        (lp * 1.7).tanh() * 0.78
                    }
                    EqEffect::LoFi => {
                        let lp = ch.states[0].run(coeffs[0], dry as f64) as f32;
                        if ch.hold_n == 0 {
                            ch.hold_v = (lp * 96.).round() / 96.;
                            ch.hold_n = lofi_period - 1;
                        } else {
                            ch.hold_n -= 1;
                        }
                        ch.hold_v
                    }
                    EqEffect::Echo => {
                        let delayed = ch.echo.read(fs * 0.24);
                        ch.echo.write(dry + delayed * 0.32);
                        dry + delayed * 0.48
                    }
                    EqEffect::Chorus => {
                        let lfo = (phase + channel as f64 * 0.9).sin() as f32;
                        let delayed = ch.chorus.read(fs * (14. + 3. * lfo) / 1000.);
                        ch.chorus.write(dry);
                        dry * 0.72 + delayed * 0.55
                    }
                    EqEffect::Reverb => {
                        let delays = [fs * 0.0297, fs * 0.0371, fs * 0.0411];
                        let feedback = [0.72, 0.70, 0.68];
                        let mut rev = 0.;
                        for i in 0..3 {
                            let d = ch.reverb[i].read(delays[i]);
                            ch.reverb[i].write(dry + d * feedback[i]);
                            rev += d;
                        }
                        dry * 0.80 + (rev / 3.) * 1.15
                    }
                }
            };
            y = dry as f64 + (wet as f64 - dry as f64) * self.effect_mix as f64;
        }
        y as f32 * self.preamp
    }
    /// Zero-latency, channel-linked sample peak limiter after volume and fade.
    #[inline]
    pub(crate) fn frame(&mut self, frame: &mut [f32], volume: f32) {
        let mut peak = 0f32;
        for (c, x) in frame.iter_mut().enumerate() {
            *x = self.process(c, *x);
        }
        if self.capture {
            self.shared.tap.push(frame);
        }
        for x in frame.iter_mut() {
            *x *= volume;
            peak = peak.max(x.abs());
        }
        if self.enabled
            || self.count != 0
            || self.preamp != 1.
            || self.effect_mix > 0.001
            || self.active_effect != EqEffect::None
            || self.wanted_effect != self.active_effect
            || self.limit < 1.
            || peak > 1.
        {
            self.limit += (1. - self.limit) * self.release;
            if self.limit > 0.9998 {
                self.limit = 1.;
            }
            if peak * self.limit > 1. {
                self.limit = 1. / peak;
            }
            if self.limit < 1. {
                for s in frame.iter_mut() {
                    *s = (*s * self.limit).clamp(-1., 1.);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_curve_headroom_accounts_for_adjacent_bands() {
        let mut cfg = EqConfig::basic(true, [1., 4.5, 4.5, 2., 0.5, 0.]);
        cfg.preamp = None;
        for rate in [44100., 48000., 96000.] {
            let db = cfg.preamp_db(rate);
            assert!((-5.6..=-5.4).contains(&db), "{rate} Hz, {db} dB");
            let eq = Arc::new(EqShared::new());
            eq.configure(cfg);
            let mut out = EqRuntime::new(eq, rate, 1);
            let rms = sine_rms(rate, 394., &mut out, 24000);
            assert!((0.172..=0.177).contains(&rms), "{rms}");
            let mut response = [0.; 1];
            cfg.response_db(rate, &[394.], &mut response);
            let measured = 20. * (rms * std::f32::consts::SQRT_2 / 0.25).log10();
            assert!((response[0] - measured).abs() < 0.04);
        }
    }

    #[test]
    fn songs_that_are_turned_down_already_leave_room() {
        let mut cfg = EqConfig::basic(true, [5., 4., 3., 1., 0., 0.]);
        cfg.preamp = None;
        assert!((-5.8..=-5.6).contains(&cfg.preamp_db(48000.)));
        for (room, wanted) in [(3., -2.7), (6., 0.), (11., 0.), (f32::NAN, -5.7)] {
            cfg.room = room;
            assert!((cfg.preamp_db(48000.) - wanted).abs() < 0.11, "{room}: {}", cfg.preamp_db(48000.));
        }
        cfg.preamp = Some(-4.);
        assert_eq!(cfg.preamp_db(48000.), -4.);
    }

    #[test]
    fn limiter_links_channels_and_recovers() {
        let eq = Arc::new(EqShared::new());
        eq.configure(EqConfig::basic(true, [0.; 6]));
        let mut rt = EqRuntime::new(eq, 48000., 2);
        let mut peak = [2., -0.8];
        rt.frame(&mut peak, 1.);
        assert_eq!(peak, [1., -0.4]);
        let mut next = [0.5, 0.5];
        rt.frame(&mut next, 1.);
        assert!((0.25..0.26).contains(&next[0]));
        for _ in 0..48000 {
            rt.frame(&mut [0., 0.], 1.);
        }
        rt.frame(&mut peak, 0.5);
        assert_eq!(peak, [0.5, -0.2]);
    }

    #[test]
    fn live_changes_keep_stereo_aligned_and_bypass_recovers() {
        let eq = Arc::new(EqShared::new());
        let mut rt = EqRuntime::new(eq.clone(), 44100., 2);
        for n in 0..80000 {
            if n % 2048 == 0 && n < 30000 {
                let gain = if n % 4096 == 0 { 6. } else { -6. };
                eq.configure(EqConfig {
                    enabled: true,
                    gains: [gain; 12],
                    preamp: Some(6.),
                    room: 0.,
                    effect: EqEffect::None,
                });
            }
            if n == 30000 {
                eq.configure(EqConfig::default());
            }
            if n % 128 == 0 {
                rt.begin_buffer();
            }
            let s = 0.8 * (n as f32 * 0.017).sin();
            let mut frame = [s, s];
            rt.frame(&mut frame, 1.);
            assert_eq!(frame[0], frame[1]);
            assert!(frame[0].abs() <= 1.);
            if n > 79000 {
                assert_eq!(s, frame[0]);
            }
        }
    }

    #[test]
    fn pro_adds_only_selected_filters_and_rejects_bad_gains() {
        let mut cfg = EqConfig::default();
        cfg.enabled = true;
        cfg.gains[9] = 6.;
        cfg.gains[2] = f32::NAN;
        let eq = Arc::new(EqShared::new());
        eq.configure(cfg);
        let mut rt = EqRuntime::new(eq, 48000., 2);
        assert_eq!(rt.count, 1);
        assert_eq!(rt.active[0], 9);
        let a = sine_rms(48000., 4800., &mut rt, 12000);
        let b = sine_rms(48000., 120., &mut rt, 12000);
        assert!(a / b > 1.95);
    }

    fn sine_rms(fs: f32, freq: f32, eq: &mut EqRuntime, samples: usize) -> f32 {
        let mut sum = 0f64;
        let mut count = 0usize;
        for n in 0..samples {
            let x = (std::f32::consts::TAU * freq * n as f32 / fs).sin() * 0.25;
            let y = eq.process(0, x);
            if n > samples / 2 {
                sum += (y as f64) * (y as f64);
                count += 1;
            }
        }
        (sum / count.max(1) as f64).sqrt() as f32
    }

    #[test]
    fn bypass_is_transparent() {
        let shared = Arc::new(EqShared::new());
        let mut rt = EqRuntime::new(shared, 48000., 2);
        rt.begin_buffer();
        for n in 0..1000 {
            let x = (n as f32 * 0.1).sin();
            let y = rt.process(0, x);
            assert!((x - y).abs() < 1e-6);
        }
    }

    #[test]
    fn peaking_band_boosts_mid_frequency_after_smoothing() {
        let shared = Arc::new(EqShared::new());
        let flat = sine_rms(
            48000.,
            1000.,
            &mut EqRuntime::new(Arc::clone(&shared), 48000., 2),
            48000,
        );
        shared.set(true, &[0., 0., 0., 6., 0., 0.]);
        let mut rt = EqRuntime::new(shared, 48000., 2);
        rt.begin_buffer();
        let boosted = sine_rms(48000., 1000., &mut rt, 96000);
        assert!(boosted > flat * 1.7, "flat={flat} boosted={boosted}");
    }

    #[test]
    fn disable_ramps_back_to_transparent() {
        let shared = Arc::new(EqShared::new());
        shared.set(true, &[6., 6., 6., 6., 6., 6.]);
        let mut rt = EqRuntime::new(Arc::clone(&shared), 48000., 2);
        rt.begin_buffer();
        shared.set(false, &[6., 6., 6., 6., 6., 6.]);
        rt.begin_buffer();
        let shaped = sine_rms(48000., 1000., &mut rt, 96000);
        let mut flat = EqRuntime::new(Arc::new(EqShared::new()), 48000., 2);
        flat.begin_buffer();
        let bypass = sine_rms(48000., 1000., &mut flat, 96000);
        assert!(
            (shaped - bypass).abs() < 0.002,
            "shaped={shaped} bypass={bypass}"
        );
    }

    #[test]
    fn underwater_muffles_highs_and_bypasses_smoothly() {
        let eq = Arc::new(EqShared::new());
        let mut cfg = EqConfig::basic(true, [0.; 6]);
        cfg.preamp = Some(0.);
        cfg.effect = EqEffect::Underwater;
        eq.configure(cfg);
        let mut rt = EqRuntime::new(eq.clone(), 48000., 2);
        let low = sine_rms(48000., 180., &mut rt, 48000);
        let high = sine_rms(48000., 5000., &mut rt, 48000);
        assert!(low > 0.12, "low={low}");
        assert!(high < low * 0.15, "low={low} high={high}");

        let mut dry = cfg;
        dry.effect = EqEffect::None;
        eq.configure(dry);
        rt.begin_buffer();
        assert_eq!(rt.wanted_effect, EqEffect::None);
        assert_eq!(rt.active_effect, EqEffect::Underwater);
        assert!(rt.effect_mix > 0.5);
        for _ in 0..48000 {
            rt.process(0, 0.);
        }
        assert_eq!(rt.active_effect, EqEffect::None);
        assert!(rt.effect_mix < 0.001);
        let restored = sine_rms(48000., 5000., &mut rt, 48000);
        assert!(restored > 0.15, "restored={restored}");
    }

    #[test]
    fn underwater_wave_sweeps_cutoff() {
        let eq = Arc::new(EqShared::new());
        let mut cfg = EqConfig::basic(true, [0.; 6]);
        cfg.preamp = Some(0.);
        cfg.effect = EqEffect::UnderwaterWave;
        eq.configure(cfg);
        let mut rt = EqRuntime::new(eq, 48000., 2);
        let before = rt.fx_coeffs[0].b1;
        for _ in 0..12000 {
            rt.process(0, 0.);
        }
        assert!((rt.fx_coeffs[0].b1 - before).abs() > 1e-5);
    }

    #[test]
    fn every_effect_is_bounded_and_audible() {
        let mut results = Vec::new();
        for effect in EqEffect::ALL {
            let eq = Arc::new(EqShared::new());
            let mut cfg = EqConfig::basic(true, [0.; 6]);
            cfg.preamp = Some(0.);
            cfg.effect = effect;
            eq.configure(cfg);
            let mut rt = EqRuntime::new(eq, 48000., 2);
            let mut diff = 0f64;
            let mut peak = 0f32;
            for n in 0..48000 {
                let x = (n as f32 * 0.07).sin() * 0.3;
                let mut frame = [x, -x * 0.5];
                rt.frame(&mut frame, 1.);
                assert!(frame[0].is_finite() && frame[1].is_finite());
                peak = peak.max(frame[0].abs()).max(frame[1].abs());
                if n > 24000 {
                    diff += (frame[0] - x).abs() as f64;
                }
            }
            assert!(peak <= 1.00001, "{effect:?} peak={peak}");
            results.push((effect, diff));
        }
        for (effect, diff) in results {
            if effect == EqEffect::None {
                assert!(diff < 0.1, "None diff={diff}");
            } else {
                assert!(diff > 0.5, "{effect:?} diff={diff}");
            }
        }
    }

    #[test]
    fn cut_reduces_its_band_and_others_are_less_affected() {
        let shared = Arc::new(EqShared::new());
        let flat_hi = sine_rms(
            48000.,
            6000.,
            &mut EqRuntime::new(Arc::clone(&shared), 48000., 2),
            48000,
        );
        shared.set(true, &[0., 0., 0., -6., 0., 0.]);
        let mut rt = EqRuntime::new(shared, 48000., 2);
        rt.begin_buffer();
        let cut = sine_rms(48000., 1000., &mut rt, 96000);
        let mut rt2 = EqRuntime::new(Arc::new(EqShared::new()), 48000., 2);
        let flat_mid = sine_rms(48000., 1000., &mut rt2, 48000);
        assert!(cut < flat_mid * 0.55, "cut={cut} flat={flat_mid}");
        let mut rt3 = EqRuntime::new(Arc::new(EqShared::new()), 48000., 2);
        assert!((flat_hi - sine_rms(48000., 6000., &mut rt3, 48000)).abs() < 0.02);
    }
}
