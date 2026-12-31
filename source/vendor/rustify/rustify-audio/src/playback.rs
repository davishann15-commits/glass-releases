use crate::eq::{EqRuntime, EqShared, EQ_BANDS};
use crate::mix::{Blend, Blender, Phrase, Tempo};
#[cfg(target_os = "linux")]
use crate::pulse;
use crate::pitch::Pitch;
use crate::speech::Stretch;
use crate::StreamDecoder;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const FADE_SECS: f32 = 0.12;
/// How long the loudness of a song takes from nothing to its own. It changes while the song plays, and
/// nobody should notice.
const LEVEL_SECS: f32 = 1.;

/// What the samples are multiplied by at this place of the slider. Ears hear loudness by its order of
/// magnitude, so a slider that multiplies directly does nearly everything at its lower end. As in
/// Spotify's app for the desktop, all of it are 50 dB: at 0.3, 0.2 and 0.1 that turns the sound down by
/// 35, 40 and 45 dB.
fn amplitude(slider: f32) -> f32 {
    // On iOS the phone's hardware volume is Glass's volume; the software slider is
    // only tracked so Spotify Connect can show it, and the output stays at full scale.
    if cfg!(target_os = "ios") {
        return 1.;
    }
    if slider > 0. { 10f32.powf(2.5 * (slider.min(1.) - 1.)) } else { 0. }
}

/// How one output channel takes samples of a source frame. Stereo music sent to a multi-channel
/// device is spread over its speakers, with no right-channel signal in the subwoofer and a balanced
/// center mix; a mono device hears both sides instead of the left alone.
#[derive(Clone, Copy)]
enum Tap {
    Silent,
    One(usize, f32),
    Two(usize, f32, usize, f32),
    Surround(usize),
    SurroundMono,
}

impl Tap {
    fn sample(self, source: impl Fn(usize) -> f32) -> f32 {
        // Use the same 5.1 order as the upmix. Leave out LFE and reserve
        // headroom for a full-scale center and surround on each side.
        let side = |i: usize| {
            let gain = std::f32::consts::FRAC_1_SQRT_2;
            (source(i) + gain * (source(2) + source(4 + i))) / (1. + 2. * gain)
        };
        match self {
            Self::Surround(i) => side(i),
            Self::SurroundMono => 0.5 * (side(0) + side(1)),
            Self::Silent => 0.,
            Self::One(c, gain) => source(c) * gain,
            Self::Two(a, ga, b, gb) => source(a) * ga + source(b) * gb,
        }
    }
}

fn output_taps(src: usize, dst: usize) -> Vec<Tap> {
    let src = src.max(1);
    let dst = dst.max(1);
    match (src, dst) {
        (6, 2) => return vec![Tap::Surround(0), Tap::Surround(1)],
        (6, 1) => return vec![Tap::SurroundMono],
        _ => {}
    }
    if src == dst || src > 2 {
        return (0..dst).map(|c| Tap::One(c % src, 1.)).collect();
    }
    const S: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let one = |c: usize, g: f32| Tap::One(c, g);
    let left = |g: f32| one(0, g);
    let right = |g: f32| one(1, g);
    let center = Tap::Two(0, 0.5, 1, 0.5);
    if src == 1 {
        return (0..dst)
            .map(|c| {
                if matches!(dst, 6..=8) && c == 3 {
                    Tap::Silent
                } else if dst >= 3 && c >= 2 && !matches!(dst, 4 | 5) {
                    one(0, S)
                } else {
                    one(0, 1.)
                }
            })
            .collect();
    }
    match dst {
        1 => vec![Tap::Two(0, 0.5, 1, 0.5)],
        2 => vec![left(1.), right(1.)],
        3 => vec![left(1.), right(1.), center],
        4 => vec![left(1.), right(1.), left(S), right(S)],
        5 => vec![left(1.), right(1.), center, left(S), right(S)],
        6 => vec![left(1.), right(1.), center, Tap::Silent, left(S), right(S)],
        7 => vec![left(1.), right(1.), center, Tap::Silent, center, left(S), right(S)],
        8 => vec![left(1.), right(1.), center, Tap::Silent, left(S), right(S), left(S), right(S)],
        _ => {
            let mut out: Vec<Tap> = (0..dst)
                .map(|c| match c {
                    0 => left(1.),
                    1 => right(1.),
                    2 => center,
                    3 => Tap::Silent,
                    c if c % 2 == 0 => left(S),
                    _ => right(S),
                })
                .collect();
            out.truncate(dst);
            out
        }
    }
}

/// On Windows cpal starts the output thread at normal priority unless its `realtime` feature is
/// on. Register it with MMCSS so heavy CPU or disk load cannot starve the callback.
#[cfg(target_os = "windows")]
mod mmcss {
    use std::ffi::c_void;

    #[link(name = "avrt")]
    extern "system" {
        fn AvSetMmThreadCharacteristicsW(task_name: *const u16, task_index: *mut u32) -> *mut c_void;
        fn AvSetMmThreadPriority(handle: *mut c_void, priority: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    const PRO_AUDIO: [u16; 10] = [
        b'P' as u16, b'r' as u16, b'o' as u16, b' ' as u16, b'A' as u16,
        b'u' as u16, b'd' as u16, b'i' as u16, b'o' as u16, 0,
    ];
    const AUDIO: [u16; 6] = [b'A' as u16, b'u' as u16, b'd' as u16, b'i' as u16, b'o' as u16, 0];

    fn register(task: &[u16]) -> *mut c_void {
        let mut index = 0u32;
        unsafe { AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) }
    }

    /// Callback-thread MMCSS registration. "Pro Audio" puts the callback in the
    /// High scheduling category above foreground games; "Audio" is the fallback.
    pub struct Boost {
        handle: *mut c_void,
        attempts: u32,
    }
    // The handle is only touched on the callback thread owning this Boost.
    unsafe impl Send for Boost {}

    impl Boost {
        pub fn new() -> Self {
            Self { handle: std::ptr::null_mut(), attempts: 0 }
        }

        pub fn ensure(&mut self) {
            if !self.handle.is_null() || self.attempts >= 64 {
                return;
            }
            self.attempts += 1;
            let mut handle = register(&PRO_AUDIO);
            if handle.is_null() {
                handle = register(&AUDIO);
            }
            if !handle.is_null() {
                self.handle = handle;
                // AVRT_PRIORITY_CRITICAL keeps the callback above ordinary work.
                unsafe { AvSetMmThreadPriority(handle, 2); }
            }
        }
    }

    /// Decode/resample worker: keep it ahead of ordinary background load. Its
    /// MMCSS registration lasts for the worker thread's lifetime.
    pub fn boost_stream_worker() {
        let handle = register(&AUDIO);
        if handle.is_null() {
            unsafe { SetThreadPriority(GetCurrentThread(), 2); } // THREAD_PRIORITY_HIGHEST
        } else {
            unsafe { AvSetMmThreadPriority(handle, 2); }
        }
    }
}

/// Hides a cut in the sound, as after a seek or when the decoder was late: what was heard last dies
/// away while the rest fades in from silence. A jump between the two would click.
struct Splice {
    last: Vec<f32>,
    rest: Vec<f32>,
    decay: f32,
}
impl Splice {
    fn new(channels: usize, rate: u32) -> Self {
        let silence = vec![0.; channels];
        let decay = (-1. / (0.004 * rate.max(1) as f32)).exp();
        Self { last: silence.clone(), rest: silence, decay }
    }
    fn cut(&mut self) {
        self.rest.copy_from_slice(&self.last)
    }
    /// Cancel only the discontinuity at a live edit, without ducking the music.
    fn join(&mut self, frame: &[f32]) {
        for ((rest, last), x) in self.rest.iter_mut().zip(&self.last).zip(frame) {
            *rest = last - x;
        }
    }
    fn frame(&mut self, frame: &mut [f32]) {
        for ((x, rest), last) in frame.iter_mut().zip(&mut self.rest).zip(&mut self.last) {
            *x += *rest;
            *rest *= self.decay;
            *last = *x
        }
    }
    /// Nothing to play, so only what still dies away.
    fn silence(&mut self, output: &mut [f32]) {
        output.fill(0.);
        output.chunks_exact_mut(self.last.len()).for_each(|frame| self.frame(frame))
    }
}

/// Which frame of the song is heard now. The output takes frames long before their turn, on Windows
/// 100 ms, and lyrics would run ahead of the voice by as much.
#[derive(Clone, Copy, Default)]
struct Heard {
    /// The frame after the last one the output has, and when its turn is. Without a time it is now.
    end: u64,
    at: Option<Instant>,
    /// The song goes on from here after a seek, or begins here. What was before it is still heard for
    /// a moment and does not count.
    from: u64,
    /// How much faster than the clock it goes on. 0 for a song, 1 for a podcast at twice its speed.
    faster: f64,
}
impl Heard {
    fn new(from: u64) -> Self {
        Self { end: from, at: None, from, faster: 0. }
    }
    /// The output took `frames` at `now`, and the first of them is heard after `delay`.
    fn took(&mut self, end: u64, frames: usize, now: Instant, delay: Option<Duration>, rate: u32) {
        if end < self.end {
            self.from = end
        }
        self.end = end;
        self.at = delay.map(|d| now + d.min(Duration::from_secs(2)) + Duration::from_secs_f64(frames as f64 / rate.max(1) as f64));
    }
    fn frame(&self, now: Instant, rate: u32) -> u64 {
        let left = self.at.map_or(0., |at| at.saturating_duration_since(now).as_secs_f64() * rate as f64);
        self.end.saturating_sub((left * (1. + self.faster)) as u64).max(self.from)
    }
}

pub struct Player {
    inner: PlayerInner,
    lost: Arc<AtomicBool>,
}

enum PlayerInner {
    Full(FullInner),
    Stream(StreamInner),
}

struct FullInner {
    stream: Stream,
    out_rate: u32,
    src_frames: u64,
    src_rate: u32,
    position: Arc<AtomicU64>,
    heard: Arc<Mutex<Heard>>,
    playing: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    gain: Arc<AtomicU32>,
    eq: Arc<EqShared>,
}

/// Fixed-capacity ring for decoded samples. Reading never shifts the rest of
/// the queue, keeping the audio callback O(chunk) and allocation-free.
struct SampleRing {
    data: Vec<f32>,
    head: usize,
    len: usize,
}
impl SampleRing {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            data: vec![0.; capacity.max(1)],
            head: 0,
            len: 0,
        }
    }
    fn len(&self) -> usize {
        self.len
    }
    fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
    fn push(&mut self, samples: &[f32]) {
        let cap = self.data.len();
        let n = samples.len().min(cap - self.len);
        if n == 0 {
            return;
        }
        let start = (self.head + self.len) % cap;
        let first = (cap - start).min(n);
        self.data[start..start + first].copy_from_slice(&samples[..first]);
        let rest = n - first;
        if rest > 0 {
            self.data[..rest].copy_from_slice(&samples[first..first + rest]);
        }
        self.len += n;
    }
    fn take(&mut self, out: &mut [f32]) -> usize {
        let cap = self.data.len();
        let n = out.len().min(self.len);
        if n == 0 {
            return 0;
        }
        let first = (cap - self.head).min(n);
        out[..first].copy_from_slice(&self.data[self.head..self.head + first]);
        let rest = n - first;
        if rest > 0 {
            out[first..first + rest].copy_from_slice(&self.data[..rest]);
        }
        self.head = (self.head + n) % cap;
        self.len -= n;
        n
    }
}

struct StreamQueue {
    samples: SampleRing,
    eof: bool,
    error: Option<String>,
    generation: u64,
    tempo: Tempo,
    /// How fast this one is played wherever it goes on from. Its pitch stays unless `vinyl`.
    pace: f32,
    /// The pitch moves with the pace, like a record.
    vinyl: bool,
    speech: bool,
    /// Frames since `tempo` began.
    played: u64,
    /// How many semitones higher the song is played.
    shift: f32,
    /// What the samples are to be multiplied by, and what they are multiplied by now.
    gain: f32,
    level: f32,
    level_step: f32,
    /// While a seek for a live timing edit is decoding, keep the old audio audible.
    retiming: bool,
    joined: bool,
    /// Dry audio from the start of the overlap. Owned by the outgoing song so
    /// its worker can rebuild it after a drag and release it after handover.
    phrase: Option<Phrase>,
    rebuild: Option<(u64, u64)>,
    stop: bool,
}
impl StreamQueue {
    fn cue(&mut self, tempo: Tempo, live: bool) {
        self.retiming = live;
        self.rebuild = None;
        if !self.retiming {
            self.samples.clear();
        }
        self.tempo = tempo;
        self.played = 0;
        self.eof = false;
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
    }
    /// Playing on from there.
    fn tempo_at(&self, from: u64) -> Tempo {
        if self.speech {
            Tempo::speech(from, self.pace)
        } else if self.vinyl {
            Tempo::vinyl(from, self.pace)
        } else {
            Tempo::steady(from, self.pace)
        }
    }
    /// Goes over to the pace a song should have. Until the decoder is there, the old one is heard, so
    /// this waits for enough of it: a slider that moves would get ahead of every decoder.
    fn follow_pace(&mut self) {
        let enough = self.eof || self.samples.len() >= self.samples.data.len() / 5;
        if self.speech || self.retiming || (self.tempo.rest() == self.pace && self.tempo.vinyl == self.vinyl) || !enough || self.samples.is_empty() {
            return;
        }
        let tempo = self.tempo.turned(self.played, self.pace, self.vinyl);
        self.cue(tempo, true)
    }
    /// Goes on in another key from here. Until the decoder is there, the old one is heard.
    fn retune(&mut self, shift: f32) {
        if std::mem::replace(&mut self.shift, shift) == shift || self.eof && self.samples.is_empty() {
            return;
        }
        self.retiming = !self.samples.is_empty();
        self.eof = false;
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
    }
    fn next_level(&mut self) -> f32 {
        self.level += (self.gain - self.level).clamp(-self.level_step, self.level_step);
        self.level
    }
    /// The decoder has to catch up. At the end of a song there is nothing to wait for.
    fn is_late(&self) -> bool {
        self.samples.is_empty() && !self.eof
    }
    /// Enough is there to start a blend.
    fn is_ready(&self) -> bool {
        self.error.is_none()
            && (self.samples.len() >= self.samples.data.len() / 4 || self.eof && !self.samples.is_empty())
    }
}

/// A song on its way to the output. Its decoder thread is the last to let go of it, so the callback
/// never has to free one.
struct Song {
    queue: Mutex<StreamQueue>,
    wake: Condvar,
    duration_ms: u64,
}
impl Song {
    fn of(reader: &StreamDecoder, rate: u32, channels: usize, duration_ms: u64) -> Self {
        let mut song = Self::new(rate, channels, duration_ms, reader.shift);
        if let Ok(q) = song.queue.get_mut() {
            (q.gain, q.level) = (reader.gain, reader.gain);
            q.pace = reader.pace;
            q.vinyl = reader.vinyl;
            q.tempo = if reader.vinyl { Tempo::vinyl(0, reader.pace) } else { Tempo::steady(0, reader.pace) }
        }
        song
    }
    /// Two seconds of room.
    fn new(rate: u32, channels: usize, duration_ms: u64, shift: f32) -> Self {
        Self {
            queue: Mutex::new(StreamQueue {
                samples: SampleRing::with_capacity((rate as usize * 2).max(1) * channels),
                eof: false,
                error: None,
                generation: 0,
                tempo: Tempo::normal(0),
                pace: 1.,
                vinyl: false,
                speech: false,
                played: 0,
                shift,
                gain: 1.,
                level: 1.,
                level_step: 1. / (LEVEL_SECS * rate.max(1) as f32),
                retiming: false,
                joined: false,
                phrase: None,
                rebuild: None,
                stop: false,
            }),
            wake: Condvar::new(),
            duration_ms,
        }
    }
    fn take(&self, q: &mut StreamQueue, out: &mut [f32], channels: usize) -> usize {
        let low = q.samples.data.len() * 3 / 4;
        let before = q.samples.len();
        let count = q.samples.take(out);
        q.played += (count / channels) as u64;
        if before > low && q.samples.len() <= low {
            self.wake.notify_one();
        }
        count
    }
    /// Speech keeps its own.
    fn set_tempo(&self, pace: f32, vinyl: bool) {
        if let Ok(mut q) = self.queue.lock() {
            if !q.speech {
                q.pace = pace;
                q.vinyl = vinyl;
                q.follow_pace();
                self.wake.notify_one();
            }
        }
    }
    fn stop(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.stop = true;
            self.wake.notify_one();
        }
    }
}

/// The song that is mixed in next. Counted in frames of the output.
struct Next {
    song: Arc<Song>,
    /// As it was asked for, and as it is with the outgoing song at its pace.
    planned: Blend,
    blend: Blend,
    /// The paces of both songs that it was made for, and whether their pitch follows them.
    paces: [f32; 2],
    vinyl: bool,
    leave: u64,
    length: u64,
    /// Frames of the blend that were played. 0 while it has not begun.
    at: u64,
    /// An audition may start directly on the first blended frame.
    wait_for_input: bool,
    /// Keep both clocks advancing while "No transition" is still a draft.
    bypassed: bool,
}

/// What the callback plays.
struct Mix {
    channels: usize,
    song: Arc<Song>,
    next: Option<Next>,
    /// Counts the times a blend handed over to the incoming song.
    handovers: u64,
    /// Counts the seeks.
    cuts: u64,
    /// Changes to the sounding transition, distinct from a transport seek.
    edits: u64,
    reset_filters: bool,
}
impl Mix {
    fn new(song: Arc<Song>, channels: usize) -> Self {
        Self { channels, song, next: None, handovers: 0, cuts: 0, edits: 0, reset_filters: false }
    }
    fn is_mixing(&self) -> bool {
        self.next.as_ref().is_some_and(|next| next.at > 0)
    }
    /// The song a listener would name: the incoming one as soon as it starts playing over the
    /// outgoing one, while the tail of the outgoing one still sounds underneath.
    fn shown(&self) -> &Arc<Song> {
        match &self.next {
            Some(next) if next.at > 0 => &next.song,
            _ => &self.song,
        }
    }
    fn position(&self) -> u64 {
        self.shown().queue.lock().map_or(0, |q| q.tempo.position(q.played) as u64)
    }
    /// How much of the song goes by in a frame of the output.
    fn speed(&self) -> f64 {
        self.shown().queue.lock().map_or(1., |q| q.tempo.speed(q.played))
    }
    fn is_over(&self) -> bool {
        !self.is_mixing() && self.song.queue.lock().is_ok_and(|q| q.eof && q.samples.is_empty())
    }
    /// Writes what comes next. Returns less than asked when a decoder is late or the music is over.
    fn fill(&mut self, out: &mut [f32], blender: &mut Blender) -> usize {
        if std::mem::take(&mut self.reset_filters) {
            blender.reset_filters();
        }
        let channels = self.channels;
        let mut done = 0;
        while done < out.len() {
            let out = &mut out[done..];
            let mut count = out.len();
            let Ok(mut q) = self.song.queue.lock() else { break };
            if std::mem::take(&mut q.joined) {
                self.edits += 1;
            }
            if let Some(next) = &mut self.next {
                let Ok(mut n) = next.song.queue.lock() else { break };
                if std::mem::take(&mut n.joined) {
                    self.edits += 1;
                }
                let past = q.tempo.position(q.played) - next.leave as f64;
                if next.at == 0 && next.wait_for_input && past >= 0. && !n.is_ready() {
                    break;
                }
                // After a seek to somewhere behind it, the chance is gone.
                if next.at > 0 || (0. ..2.).contains(&past) && n.is_ready() {
                    if next.at == 0 {
                        blender.begin();
                    }
                    let before = next.at;
                    for frame in out.chunks_exact_mut(channels).take((next.length - before) as usize) {
                        // One that waits alone would lose the beat of the other.
                        if q.is_late() || n.is_late() {
                            break;
                        }
                        if self.song.take(&mut q, &mut blender.from, channels) == 0 {
                            blender.die_away(true);
                        }
                        if next.song.take(&mut n, &mut blender.to, channels) == 0 {
                            blender.die_away(false);
                        }
                        if let Some(phrase) = &mut q.phrase {
                            phrase.apply(&next.blend, next.at, next.length, &mut blender.from);
                        }
                        blender.levels = [q.next_level(), n.next_level()];
                        blender.mix(&next.blend, next.at, next.length, frame);
                        if next.bypassed {
                            for (out, x) in frame.iter_mut().zip(&blender.to) {
                                *out = x * blender.levels[1]
                            }
                        }
                        next.at += 1;
                    }
                    self.handovers += (before == 0 && next.at > 0) as u64;
                    done += (next.at - before) as usize * channels;
                    if next.at == before {
                        break;
                    }
                    if next.at == next.length {
                        drop((q, n));
                        let song = self.next.take().map(|next| next.song);
                        if let Some(song) = song {
                            std::mem::replace(&mut self.song, song).stop();
                        }
                    }
                    continue;
                }
                if past < 0. {
                    count = q.tempo.frames_until(q.played, next.leave as f64, count / channels) * channels;
                }
            }
            let got = self.song.take(&mut q, &mut out[..count], channels);
            if got == 0 {
                break;
            }
            if q.gain != 1. || q.level != 1. {
                for frame in out[..got].chunks_exact_mut(channels) {
                    let level = q.next_level();
                    frame.iter_mut().for_each(|x| *x *= level)
                }
            }
            done += got;
        }
        done
    }
    /// Goes on with the shown song at another place. That ends a blend, and one to come stays.
    fn seek(&mut self, target: u64) -> Result<(), String> {
        self.cuts += 1;
        if let Some(next) = self.next.take_if(|next| next.at > 0) {
            std::mem::replace(&mut self.song, next.song).stop();
        }
        let mut q = self.song.queue.lock().map_err(|_| "audio queue unavailable")?;
        let tempo = q.tempo_at(target);
        q.cue(tempo, false);
        self.song.wake.notify_one();
        Ok(())
    }
    /// Plays speech from the same place at another speed. `false` while two songs sound.
    fn set_pace(&mut self, pace: f32) -> bool {
        if self.is_mixing() {
            return false;
        }
        let Ok(mut q) = self.song.queue.lock() else { return false };
        q.speech = true;
        if q.pace != pace {
            q.pace = pace;
            let tempo = q.tempo_at(q.tempo.position(q.played) as u64);
            q.cue(tempo, false);
            self.cuts += 1;
            self.song.wake.notify_one()
        }
        true
    }
}

struct StreamShared {
    mix: Mutex<Mix>,
    /// The callback never waits for it.
    heard: Mutex<Heard>,
    handovers: AtomicU64,
    mixing: AtomicBool,
    playing: AtomicBool,
    finished: AtomicBool,
    volume: AtomicU32,
    gain: AtomicU32,
    eq: Arc<EqShared>,
}

struct StreamInner {
    stream: Stream,
    shared: Arc<StreamShared>,
    out_rate: u32,
    seen_handovers: AtomicU64,
}

impl StreamInner {
    fn plan_blend(&self, mix: &mut Mix, blend: Blend, audition: bool) -> bool {
        let Mix { song, next, edits, reset_filters, channels, .. } = mix;
        let Some(next) = next else { return false };
        let Some(planned) = blend.fit(song.duration_ms, next.song.duration_ms) else { return false };
        let vinyl = next.song.queue.lock().map_or(false, |q| q.vinyl);
        let paces = [&*song, &next.song].map(|s| s.queue.lock().map_or(1., |q| q.pace));
        let blend = planned.paced(paces[0]);
        let rate = self.out_rate;
        let frames = |ms: u64| ms * u64::from(rate) / 1000;
        let length = frames(blend.length_ms);
        let leave = frames(blend.leave_ms);
        let old = next.blend;
        let live = next.at > 0;
        // Keep elapsed beats when possible. A shorter transition may already
        // have passed that beat; in that case preserve the playhead fraction.
        let at = if next.at >= length {
            (next.at * length / next.length).clamp(1, length - 1)
        } else {
            next.at
        };
        let entering = |from: u64| Tempo::entering(from, &blend, paces, length - at, rate, vinyl);
        let first = entering(0);
        let move_a = live && (next.leave != leave || at != next.at);
        next.wait_for_input |= audition;
        let move_b = old.enter_ms != blend.enter_ms || old.speed != blend.speed || at != next.at || next.paces != paces || next.vinyl != vinyl
            || paces[0] != paces[1] && old.is_synced() != blend.is_synced()
            || (!first.is_steady() && (next.length != length || next.bypassed));
        let period = (u64::from(blend.loop_ms) * u64::from(rate) + 500) / 1000;
        let looping = period > 0 && period < length;
        if move_a || (!live && audition) || looping {
            let Ok(mut q) = song.queue.lock() else { return false };
            let missing = looping && q.rebuild.map_or_else(
                || q.phrase.as_ref().is_none_or(|p| p.frames(*channels) < period),
                |(_, n)| n < period,
            );
            if move_a || (!live && audition) || (live && missing) {
                let tempo = q.tempo_at(leave + (at as f64 * paces[0] as f64).round() as u64);
                q.cue(tempo, live);
                if live && looping {
                    q.rebuild = Some((leave, period));
                } else if live {
                    q.phrase = None;
                }
                song.wake.notify_one();
            }
            if missing && !live {
                q.phrase = Some(Phrase::new(rate, *channels, period));
            }
        }
        if move_b {
            let Ok(mut n) = next.song.queue.lock() else { return false };
            let enter = frames(blend.enter_ms) + (at as f64 * first.speed(0)).round() as u64;
            n.cue(entering(enter), live);
            if live {
                // Publish the new offset together with its new origin, even
                // when several edits arrive between two callback buffers.
                if let Ok(mut heard) = self.shared.heard.lock() {
                    (heard.end, heard.from) = (enter, 0)
                }
            }
            next.song.wake.notify_one();
        }
        *reset_filters |= old.filter != blend.filter || old.eq != blend.eq;
        next.bypassed = false;
        (next.planned, next.blend, next.paces, next.vinyl) = (planned, blend, paces, vinyl);
        next.leave = leave;
        next.length = length;
        next.at = at;
        if live || audition {
            *edits += 1;
        }
        true
    }
}

impl Drop for StreamInner {
    fn drop(&mut self) {
        if let Ok(mix) = self.shared.mix.lock() {
            mix.song.stop();
            if let Some(next) = &mix.next {
                next.song.stop();
            }
        }
    }
}

/// A decoder on its way to a place in a song.
struct Start {
    packet: Result<bool, String>,
    /// Moves what comes from there into another key.
    pitch: Option<Pitch>,
    /// Frames before that place. The pitch needs them, and nobody hears them.
    lead: u64,
}
impl Start {
    /// `tempo` is `played` frames old at `from`.
    fn new(reader: &mut StreamDecoder, from: u64, tempo: Tempo, played: u64, shift: f32, (rate, channels): (u32, usize)) -> Self {
        let lead = if shift == 0. && tempo.is_plain() { 0 } else { Pitch::lead(rate).min((from as f64 / tempo.speed(played)) as u64) };
        let from = from - (lead as f64 * tempo.speed(played)) as u64;
        let packet = reader.seek(from.saturating_mul(reader.rate as u64) / rate as u64);
        Self { packet, ..Self::here(tempo, played, shift, lead, (rate, channels)) }
    }
    /// Without looking for the place, which the decoder is at.
    fn here(tempo: Tempo, played: u64, shift: f32, lead: u64, (rate, channels): (u32, usize)) -> Self {
        let moved = shift != 0. || !tempo.is_plain();
        Self {
            packet: Ok(true),
            pitch: moved.then(|| Pitch::new(shift, rate, channels, lead as usize).paced(tempo, played)),
            lead: (lead as f64 * tempo.pace(played)).round() as u64,
        }
    }
}

fn run_stream_producer(
    mut reader: StreamDecoder,
    song: Arc<Song>,
    out_rate: u32,
    out_channels: u16,
) {
    #[cfg(all(target_os = "windows", not(test)))]
    mmcss::boost_stream_worker();
    let src_rate = reader.rate as u64;
    let src_ch = reader.channels;
    let dst_ch = out_channels as usize;
    let dst_rate = out_rate as u64;
    // Two seconds absorb CPU/disk stalls; refill in short slices so the queue
    // lock is never held across a large copy.
    let limit = (out_rate as usize * 2).max(1) * dst_ch;
    let max_chunk = (out_rate as usize / 10).max(1) * dst_ch;
    // Fractions of a source frame are counted this finely, so the speed can change a little at a time.
    let one = dst_rate << 16;
    let mut generation = 0;
    let (mut tempo, shift) = {
        let q = song.queue.lock().unwrap();
        (q.tempo, q.shift)
    };
    // How long the frames that were resampled are heard, and how many went on from here.
    let mut made = 0.;
    let mut sent = 0;
    let mut phase = 0;
    let taps = output_taps(src_ch, dst_ch);
    let mut buf = Vec::new();
    let mut chunk = Vec::with_capacity(max_chunk);
    let target = (out_rate, src_ch.min(dst_ch));
    let mut start = Start::here(tempo, 0, shift, 0, target);
    let mut staged = None;
    let mut phrase = None;
    let mut rebuilding = false;
    let mut stretch: Option<Stretch> = None;
    let mut spoken = Vec::new();
    loop {
        let mut q = song.queue.lock().unwrap();
        while !q.stop && generation == q.generation && !q.retiming && (q.samples.len() >= limit || q.eof) {
            q = song.wake.wait(q).unwrap();
        }
        if q.stop {
            break;
        }
        let current = q.generation;
        let wanted = q.tempo;
        let retiming = q.retiming;
        let rebuild = q.rebuild;
        let shift = q.shift;
        let played = q.played;
        let space = if retiming { max_chunk } else { (limit - q.samples.len()).min(max_chunk) };
        drop(q);
        if current != generation {
            generation = current;
            tempo = wanted;
            sent = if rebuild.is_some() { 0 } else { played };
            made = sent as f64;
            stretch = tempo.speech.then(|| Stretch::new(out_rate, dst_ch, tempo.speed(0)));
            buf.clear();
            phase = 0;
            if retiming {
                staged.get_or_insert_with(|| SampleRing::with_capacity(limit)).clear();
            }
            phrase = rebuild.map(|(_, period)| Phrase::new(out_rate, dst_ch, period));
            rebuilding = phrase.is_some();
            let from = rebuild.map_or(tempo.position(sent) as u64, |(leave, _)| leave);
            start = Start::new(&mut reader, from, tempo, sent, shift, target);
        }
        // Slower speech gets longer than it was, and has to fit all the same.
        let space = if stretch.is_some() { space.min((space as f64 * tempo.speed(0) * 0.9) as usize).max(dst_ch) } else { space };
        let hungry = start.pitch.as_ref().is_none_or(|p| p.ready() * dst_ch < space);
        // Carry the last source frame and fractional phase across packet boundaries.
        // Decode and resample outside the callback's queue lock.
        if hungry && matches!(start.packet, Ok(true)) && phase / one + 1 >= (buf.len() / src_ch) as u64 {
            buf.extend_from_slice(reader.samples());
            start.packet = reader.advance();
        }
        let ready = matches!(start.packet, Ok(true));
        chunk.clear();
        let frames = buf.len() / src_ch;
        // Only the bend is made here. The pitch and what is for speech take care of the pace.
        let long = if stretch.is_some() { 1. } else { 1. / tempo.pace(made as u64) };
        while hungry && chunk.len() < space {
            let i = (phase / one) as usize;
            if i >= frames || (ready && i + 1 == frames) {
                break;
            }
            let frac = (phase % one) as f32 / one as f32;
            let j = (i + 1).min(frames - 1);
            for tap in &taps {
                let a = tap.sample(|sc| buf[i * src_ch + sc]);
                let b = tap.sample(|sc| buf[j * src_ch + sc]);
                chunk.push(a + (b - a) * frac);
            }
            phase += ((src_rate << 16) as f64 * tempo.bend(made as u64)) as u64;
            if start.lead > 0 {
                start.lead -= 1
            } else {
                made += long
            }
        }
        let used = (phase / one).min(frames as u64);
        phase -= used * one;
        buf.drain(..used as usize * src_ch);
        let mut ended = !ready && buf.is_empty();
        if let Some(pitch) = &mut start.pitch {
            pitch.write(&chunk, dst_ch);
            if ended {
                pitch.finish()
            }
            chunk.clear();
            pitch.read(&mut chunk, space, dst_ch);
            ended &= pitch.ready() == 0
        }
        if let Some(s) = &mut stretch {
            spoken.clear();
            s.push(&chunk, &mut spoken);
            if ended {
                s.finish(&mut spoken)
            }
            std::mem::swap(&mut chunk, &mut spoken)
        }
        sent += (chunk.len() / dst_ch) as u64;
        if rebuilding {
            if let Some(phrase) = &mut phrase {
                phrase.write(sent as usize * dst_ch - chunk.len(), &chunk);
                if sent < phrase.frames(dst_ch) && !ended {
                    continue;
                }
            }
            // The ring still plays the previous loop. Cue the unlooped lane on
            // its original clock so switching looping off is instantaneous.
            rebuilding = false;
            (made, sent) = (0., 0);
            buf.clear();
            phase = 0;
            start = Start::new(&mut reader, tempo.from, tempo, 0, shift, target);
            continue;
        }
        let mut q = song.queue.lock().unwrap();
        if generation == q.generation {
            if let Some(ring) = staged.as_mut().filter(|_| q.retiming) {
                // Discard the frames that elapsed while seeking. Both lanes
                // stay on the same clock, including across rapid drags.
                let skip = q.played.saturating_sub(sent - (chunk.len() / dst_ch) as u64) as usize;
                let skip = skip.min(chunk.len() / dst_ch) * dst_ch;
                ring.push(&chunk[skip..]);
                let keep = sent.saturating_sub(q.played) as usize * dst_ch;
                if ring.len() > keep {
                    let discard = ring.len() - keep;
                    ring.head = (ring.head + discard) % ring.data.len();
                    ring.len = keep;
                }
                if ring.len() >= max_chunk || ended {
                    std::mem::swap(ring, &mut q.samples);
                    if q.rebuild.take().is_some() {
                        std::mem::swap(&mut q.phrase, &mut phrase);
                    }
                    q.retiming = false;
                    q.joined = true;
                }
            } else {
                q.samples.push(&chunk);
            }
            if ended {
                // Stay asleep at EOF so repeat-one can seek back to the start.
                q.error = start.packet.as_ref().err().cloned();
                q.eof = true;
            }
            q.follow_pace()
        }
        drop(q);
        if !retiming {
            phrase = None;
        }
    }
    drop(reader);
    while Arc::strong_count(&song) > 1 {
        thread::sleep(Duration::from_millis(10));
    }
}

/// Errors after which the callback is never run again. The others (a short
/// underrun, an automatic reroute, no realtime priority) leave the stream alive.
fn ends_stream(kind: cpal::ErrorKind) -> bool {
    use cpal::ErrorKind::*;
    matches!(
        kind,
        DeviceNotAvailable | StreamInvalidated | HostUnavailable
    )
}

fn on_stream_error(lost: &Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    let lost = lost.clone();
    move |err| {
        eprintln!("audio stream error: {err}");
        if ends_stream(err.kind()) {
            lost.store(true, Ordering::Relaxed);
        }
    }
}

/// Whether this is a test, or the lab on made-up data. Neither may be heard, or disturb what is playing.
#[cfg(any(test, feature = "lab"))]
fn silent() -> bool {
    cfg!(test) || std::env::var_os("RUSTIFY_FIXTURE").is_some()
}

/// Something that can take the sound.
enum Output {
    #[cfg(any(test, feature = "lab"))]
    Silent,
    #[cfg(target_os = "linux")]
    Server(pulseaudio::Client, Option<String>),
    Device(cpal::Device, cpal::StreamConfig),
}

/// Keeps an output playing until it is dropped.
enum Stream {
    #[cfg(any(test, feature = "lab"))]
    Silent { _stream: Arc<()> },
    #[cfg(target_os = "linux")]
    Server(pulse::Stream),
    Device {
        _stream: cpal::Stream,
        _device: cpal::Device,
    },
}

// Only a sound server resamples for us and wants to know what plays.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
impl Output {
    fn find(id: Option<&str>) -> Result<Self, String> {
        #[cfg(any(test, feature = "lab"))]
        if silent() {
            return Ok(Self::Silent);
        }
        #[cfg(target_os = "linux")]
        if id.is_none_or(|id| id.starts_with(pulse::SCHEME)) {
            if let Some(server) = pulse::connect() {
                let sink = id.and_then(|id| id.strip_prefix(pulse::SCHEME));
                return Ok(Self::Server(server, sink.map(str::to_owned)));
            }
        }
        let host = cpal::default_host();
        // A chosen device that is unplugged must not leave the player silent.
        let device = id
            .and_then(|raw| raw.parse().ok())
            .and_then(|id| host.device_by_id(&id))
            .or_else(|| host.default_output_device())
            .ok_or("audio output device unavailable")?;
        let mut config = device
            .default_output_config()
            .map_err(|e| format!("default output config: {e}"))?
            .config();
        #[cfg(target_os = "windows")]
        {
            // Shared-mode WASAPI otherwise queues only one device period (~10 ms). Extra
            // slack keeps late callbacks from reaching the speakers while the PC is busy.
            config.buffer_size = cpal::BufferSize::Fixed(((config.sample_rate as u64 * 80 / 1000) as u32).max(1));
        }
        Ok(Self::Device(device, config))
    }

    /// Sample rate and channels to play music of `rate` in.
    fn format(&self, rate: u32) -> (u32, u16) {
        match self {
            #[cfg(any(test, feature = "lab"))]
            Self::Silent => (rate.max(44_100), 2),
            // The equalizer is made for 44.1 kHz and more.
            #[cfg(target_os = "linux")]
            Self::Server(..) => (rate.max(44_100), pulse::CHANNELS),
            Self::Device(_, config) => (config.sample_rate, config.channels),
        }
    }

    fn play(
        self,
        rate: u32,
        title: &str,
        lost: Arc<AtomicBool>,
        #[allow(unused_mut)]
        mut fill: impl FnMut(&mut [f32], Option<Duration>) + Send + 'static,
    ) -> Result<Stream, String> {
        match self {
            #[cfg(any(test, feature = "lab"))]
            Self::Silent => {
                let stream = Arc::new(());
                let playing = Arc::downgrade(&stream);
                #[cfg(test)]
                let title = title.to_owned();
                thread::spawn(move || {
                    let mut buffer = vec![0.; rate as usize / 100 * 2];
                    let mut next = Instant::now();
                    while playing.strong_count() > 0 {
                        fill(&mut buffer, None);
                        #[cfg(test)]
                        clicks::TAPES.lock().unwrap().entry(title.clone()).or_default().extend(&buffer);
                        // Like a sound card it never makes up for lost time, which no decoder could follow.
                        next = (next + Duration::from_millis(10)).max(Instant::now());
                        thread::sleep(next.saturating_duration_since(Instant::now()));
                    }
                });
                Ok(Stream::Silent { _stream: stream })
            }
            #[cfg(target_os = "linux")]
            Self::Server(server, sink) => {
                // It asks for as much as is missing from its buffer.
                let fill = move |output: &mut [f32]| {
                    let asked = Duration::from_secs_f64((output.len() / pulse::CHANNELS as usize) as f64 / rate.max(1) as f64);
                    fill(output, Some(pulse::BUFFER.saturating_sub(asked)))
                };
                pulse::play(&server, sink.as_deref(), rate, title, fill).map(Stream::Server)
            }
            Self::Device(device, config) => {
                let fill = Arc::new(Mutex::new(fill));
                let build = |config: cpal::StreamConfig| {
                    let fill = fill.clone();
                    #[cfg(target_os = "windows")]
                    let mut boost = mmcss::Boost::new();
                    device.build_output_stream(
                        config,
                        move |output: &mut [f32], info: &cpal::OutputCallbackInfo| {
                            #[cfg(target_os = "windows")]
                            boost.ensure();
                            if let Ok(mut fill) = fill.lock() {
                                let time = info.timestamp();
                                fill(output, Some(time.playback.duration_since(time.callback)));
                            } else {
                                output.fill(0.);
                            }
                        },
                        on_stream_error(&lost),
                        None,
                    )
                };
                let stream = match build(config) {
                    Ok(stream) => stream,
                    Err(first) => {
                        if config.buffer_size != cpal::BufferSize::Default {
                            let retry = cpal::StreamConfig {
                                buffer_size: cpal::BufferSize::Default,
                                ..config
                            };
                            build(retry).map_err(|e| format!("build output stream: {first}; retry: {e}"))?
                        } else {
                            return Err(format!("build output stream: {first}"));
                        }
                    }
                };
                stream.play().map_err(|e| format!("play stream: {e}"))?;
                Ok(Stream::Device {
                    _stream: stream,
                    _device: device,
                })
            }
        }
    }
}

/// ALSA lists a device once for every way to open it, a dozen times in all. `sysdefault` takes any
/// format and shares the device with other apps. What it leaves out, like HDMI, has `plughw`,
/// which at least takes any format.
#[cfg(target_os = "linux")]
fn one_way_each(list: Vec<(String, String)>) -> Vec<(String, String)> {
    let shared = |id: &str| id.starts_with("alsa:sysdefault:CARD=");
    // Some systems list cards by name and by number. By number is what cpal adds to all of them.
    let direct = |id: &str| {
        id.strip_prefix("alsa:plughw:CARD=")
            .is_some_and(|card| card.starts_with(|c: char| c.is_ascii_digit()))
    };
    let names: HashSet<_> = list
        .iter()
        .filter(|(id, _)| shared(id))
        .map(|(_, name)| name.clone())
        .collect();
    list.into_iter()
        .filter(|(id, name)| shared(id) || direct(id) && !names.contains(name))
        .collect()
}

impl Player {
    /// Stable host ID and user-facing name of each local audio output.
    pub fn outputs() -> Vec<(String, String)> {
        #[cfg(any(test, feature = "lab"))]
        if silent() {
            return ["Headphones", "Speakers"].map(|name| (name.into(), name.into())).to_vec();
        }
        #[cfg(target_os = "linux")]
        if let Some(server) = pulse::connect() {
            return pulse::outputs(&server);
        }
        let host = cpal::default_host();
        let Ok(devices) = host.output_devices() else {
            return Vec::new();
        };
        let list = devices
            .filter_map(|d| {
                Some((
                    d.id().ok()?.to_string(),
                    d.description().ok()?.name().to_owned(),
                ))
            })
            .collect();
        #[cfg(target_os = "linux")]
        let list = one_way_each(list);
        list
    }

    pub fn play(samples: &[f32], sample_rate: u32, channels: u16) -> Result<Self, String> {
        Self::play_on(samples, sample_rate, channels, None)
    }

    pub fn play_on(
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        id: Option<&str>,
    ) -> Result<Self, String> {
        Self::play_with_eq(
            samples,
            sample_rate,
            channels,
            id,
            Arc::new(EqShared::new()),
        )
    }

    pub fn play_with_eq(
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        id: Option<&str>,
        eq: Arc<EqShared>,
    ) -> Result<Self, String> {
        Self::play_owned(
            samples.to_vec(),
            sample_rate,
            channels,
            id,
            eq,
            1.,
            "Rustify",
        )
    }

    /// `title` is what mixers call the stream.
    pub fn play_owned(
        source: Vec<f32>,
        sample_rate: u32,
        channels: u16,
        id: Option<&str>,
        eq: Arc<EqShared>,
        initial_volume: f32,
        title: &str,
    ) -> Result<Self, String> {
        let output = Output::find(id)?;
        let src_channels = channels.max(1) as usize;
        let src_rate = sample_rate.max(1);
        let (out_rate, out_channels) = output.format(src_rate);
        let src_frames = (source.len() / src_channels) as u64;
        let lost = Arc::new(AtomicBool::new(false));
        let total_out_frames = src_frames as u64 * out_rate as u64 / src_rate as u64;
        let ratio = src_rate as f64 / out_rate as f64;
        let position = Arc::new(AtomicU64::new(0));
        let playing = Arc::new(AtomicBool::new(true));
        let finished = Arc::new(AtomicBool::new(false));
        let volume = Arc::new(AtomicU32::new(amplitude(initial_volume).to_bits()));
        let gain = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let heard = Arc::new(Mutex::new(Heard::default()));
        let pos = position.clone();
        let ears = heard.clone();
        let plying = playing.clone();
        let fin = finished.clone();
        let vol = volume.clone();
        let gain_state = gain.clone();
        let eq_rt = eq.clone();
        let mono_eq = eq.clone();
        let fade_step = 1.0 / (FADE_SECS * out_rate.max(1) as f32).max(1.0);
        let mut fx = EqRuntime::new(eq_rt, out_rate as f32, out_channels as usize);
        let mut level = amplitude(initial_volume);
        let mut splice = Splice::new(out_channels as usize, out_rate);
        let taps = output_taps(src_channels, out_channels as usize);
        let mut next = 0;
        let stream = output.play(out_rate, title, lost.clone(), move |output: &mut [f32], delay| {
            let now = Instant::now();
            fx.begin_buffer();
            let frames = output.len() / out_channels as usize;
            let out_ch = out_channels as usize;
            let mono = mono_eq.mono.load(Ordering::Relaxed);
            let playing_now = plying.load(Ordering::Relaxed);
            let mut fade = f32::from_bits(gain_state.load(Ordering::Relaxed));
            let volume = f32::from_bits(vol.load(Ordering::Relaxed));
            if !playing_now && fade <= 0.0001 {
                gain_state.store(0f32.to_bits(), Ordering::Relaxed);
                level = volume;
                splice.silence(output);
                return;
            }
            let target = if playing_now { 1.0 } else { 0.0 };
            let mut frame = pos.load(Ordering::Relaxed);
            if frame != next {
                splice.cut();
                fade = 0.;
            }
            let mut played = frames;
            for i in 0..frames {
                if fade < target {
                    fade = (fade + fade_step).min(target);
                } else if fade > target {
                    fade = (fade - fade_step).max(target);
                }
                if frame >= total_out_frames {
                    fin.store(true, Ordering::Relaxed);
                }
                if frame >= total_out_frames || !playing_now && fade <= 0.0001 {
                    played = i;
                    break;
                }
                let src_pos = frame as f64 * ratio;
                let i0 = src_pos.floor() as u64;
                let frac = (src_pos - i0 as f64) as f32;
                let i1 = (i0 + 1).min(src_frames.saturating_sub(1));
                let base0 = i0 as usize * src_channels;
                let base1 = i1 as usize * src_channels;
                level += (volume - level).clamp(-fade_step, fade_step);
                for (c, tap) in taps.iter().enumerate() {
                    let s0 = tap.sample(|sc| *source.get(base0 + sc).unwrap_or(&0.0));
                    let s1 = tap.sample(|sc| *source.get(base1 + sc).unwrap_or(&s0));
                    output[i * out_ch + c] = s0 + (s1 - s0) * frac;
                }
                let out = &mut output[i * out_ch..(i + 1) * out_ch];
                fx.frame(out, level * fade);
                splice.frame(out);
                if mono && out_ch > 1 {
                    let avg = out.iter().sum::<f32>() / out_ch as f32;
                    out.fill(avg);
                }
                frame += 1;
            }
            if played < frames {
                splice.cut();
                splice.silence(&mut output[played * out_ch..]);
            }
            if played > 0 {
                crate::tap::push(&output[..played * out_ch], out_channels, out_rate);
            }
            next = frame;
            pos.store(frame, Ordering::Relaxed);
            if let Some(mut heard) = ears.try_lock().ok().filter(|_| played > 0) {
                heard.took(frame, played, now, delay, out_rate)
            }
            gain_state.store(fade.to_bits(), Ordering::Relaxed);
        })?;
        Ok(Self {
            inner: PlayerInner::Full(FullInner {
                stream,
                out_rate,
                src_frames,
                src_rate,
                position,
                heard,
                playing,
                finished,
                volume,
                gain,
                eq,
            }),
            lost,
        })
    }

    /// Decode and resample on a worker, buffering at most 500 ms of output.
    pub fn play_stream(data: Arc<Vec<u8>>, duration_ms: u64) -> Result<Self, String> {
        Self::play_stream_on(data, duration_ms, None)
    }

    pub fn play_stream_on(
        data: Arc<Vec<u8>>,
        duration_ms: u64,
        id: Option<&str>,
    ) -> Result<Self, String> {
        Self::play_stream_with_eq(data, duration_ms, id, Arc::new(EqShared::new()))
    }

    pub fn play_stream_with_eq(
        data: Arc<Vec<u8>>,
        duration_ms: u64,
        id: Option<&str>,
        eq: Arc<EqShared>,
    ) -> Result<Self, String> {
        Self::play_decoder(
            StreamDecoder::audio(data)?,
            duration_ms,
            id,
            eq,
            1.,
            "Rustify",
        )
    }

    /// `title` is what mixers call the stream.
    pub fn play_decoder(
        reader: StreamDecoder,
        duration_ms: u64,
        id: Option<&str>,
        eq: Arc<EqShared>,
        initial_volume: f32,
        title: &str,
    ) -> Result<Self, String> {
        Self::open_decoder(reader, duration_ms, id, eq, initial_volume, title, true)
    }

    /// Cue the outgoing track without leaking its first frames before the preview seek.
    pub fn cue_decoder(
        reader: StreamDecoder,
        duration_ms: u64,
        id: Option<&str>,
        eq: Arc<EqShared>,
        initial_volume: f32,
    ) -> Result<Self, String> {
        Self::open_decoder(reader, duration_ms, id, eq, initial_volume, "Rustify Mix", false)
    }

    fn open_decoder(
        reader: StreamDecoder,
        duration_ms: u64,
        id: Option<&str>,
        eq: Arc<EqShared>,
        initial_volume: f32,
        title: &str,
        playing: bool,
    ) -> Result<Self, String> {
        let duration_ms = if duration_ms == 0 {
            reader.duration_ms
        } else {
            duration_ms
        };
        let output = Output::find(id)?;
        let (out_rate, out_channels) = output.format(reader.rate);
        let out_ch = out_channels.max(1) as usize;
        let song = Arc::new(Song::of(&reader, out_rate, out_ch, duration_ms));
        let shared = Arc::new(StreamShared {
            mix: Mutex::new(Mix::new(song.clone(), out_ch)),
            heard: Mutex::new(Heard::default()),
            handovers: AtomicU64::new(0),
            mixing: AtomicBool::new(false),
            playing: AtomicBool::new(playing),
            finished: AtomicBool::new(false),
            volume: AtomicU32::new(amplitude(initial_volume).to_bits()),
            gain: AtomicU32::new(0.0f32.to_bits()),
            eq,
        });
        let sh = shared.clone();
        let fade_step = 1.0 / (FADE_SECS * out_rate.max(1) as f32).max(1.0);
        let eq_rt = shared.eq.clone();
        let mono_eq = shared.eq.clone();
        let mut fx = EqRuntime::new(eq_rt, out_rate as f32, out_ch);
        let mut level = amplitude(initial_volume);
        let mut splice = Splice::new(out_ch, out_rate);
        let mut blender = Blender::new(out_rate, out_ch);
        let mut cuts = 0;
        let mut edits = 0;
        let mut handovers = 0;
        let lost = Arc::new(AtomicBool::new(false));
        #[cfg(test)]
        let name = title.to_owned();
        let stream = output.play(out_rate, title, lost.clone(), move |output: &mut [f32], delay| {
            let now = Instant::now();
            #[cfg(test)]
            clicks::wait_for_decoder(&name, &sh, output.len());
            fx.begin_buffer();
            let frames = output.len() / out_ch;
            let mono = mono_eq.mono.load(Ordering::Relaxed);
            let playing_now = sh.playing.load(Ordering::Relaxed);
            let mut fade = f32::from_bits(sh.gain.load(Ordering::Relaxed));
            let volume = f32::from_bits(sh.volume.load(Ordering::Relaxed));
            if !playing_now && fade <= 0.0001 {
                sh.gain.store(0f32.to_bits(), Ordering::Relaxed);
                level = volume;
                splice.silence(output);
                return;
            }
            let target = if playing_now { 1.0 } else { 0.0 };
            let wanted = if playing_now {
                frames
            } else {
                frames.min((fade / fade_step).ceil() as usize)
            };
            let Ok(mut mix) = sh.mix.lock() else {
                output.fill(0.);
                return;
            };
            if std::mem::replace(&mut cuts, mix.cuts) != mix.cuts {
                splice.cut();
                fade = 0.;
            }
            let count = mix.fill(&mut output[..wanted * out_ch], &mut blender);
            let mut join = std::mem::replace(&mut edits, mix.edits) != mix.edits;
            // A handover publishes the incoming position and overlap together.
            if let Ok(mut heard) = sh.heard.try_lock() {
                let end = mix.position();
                if count > 0 || end != heard.end {
                    heard.took(end, count / out_ch, now, delay, out_rate);
                    heard.faster = mix.speed() - 1.
                }
                if std::mem::replace(&mut handovers, mix.handovers) != mix.handovers {
                    heard.from = end
                }
            }
            sh.mixing.store(mix.is_mixing(), Ordering::Release);
            sh.handovers.store(mix.handovers, Ordering::Release);
            if playing_now && mix.is_over() {
                sh.finished.store(true, Ordering::Relaxed);
            }
            drop(mix);
            for frame in output[..count].chunks_exact_mut(out_ch) {
                fade = if playing_now {
                    (fade + fade_step).min(target)
                } else {
                    (fade - fade_step).max(target)
                };
                level += (volume - level).clamp(-fade_step, fade_step);
                fx.frame(frame, level * fade);
                if std::mem::take(&mut join) {
                    splice.join(frame);
                }
                splice.frame(frame);
                if mono && out_ch > 1 {
                    let avg = frame.iter().sum::<f32>() / out_ch as f32;
                    frame.fill(avg);
                }
            }
            if count < output.len() {
                splice.cut();
                fade = 0.;
                splice.silence(&mut output[count..]);
            }
            if count > 0 {
                crate::tap::push(&output[..count], out_channels, out_rate);
            }
            sh.gain.store(fade.to_bits(), Ordering::Relaxed);
        })?;
        thread::spawn(move || run_stream_producer(reader, song, out_rate, out_channels));
        Ok(Self {
            inner: PlayerInner::Stream(StreamInner {
                stream,
                shared,
                out_rate,
                seen_handovers: AtomicU64::new(0),
            }),
            lost,
        })
    }

    /// Mixes the start of another song into the end of this one, in the same stream. Replaces a
    /// blend that has not begun. `false` when there is nothing to blend.
    pub fn blend_into(&self, reader: StreamDecoder, duration_ms: u64, blend: Blend) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return false };
        // The stream keeps the rate it was opened with, and going far below that of a song without a
        // filter is heard.
        if reader.rate > s.out_rate * 5 / 4 {
            return false;
        }
        let duration_ms = if duration_ms == 0 { reader.duration_ms } else { duration_ms };
        let Ok(mix) = s.shared.mix.lock() else { return false };
        let (song_ms, channels) = (mix.song.duration_ms, mix.channels);
        let (pace, vinyl) = mix.song.queue.lock().map_or((1., false), |q| (q.pace, q.vinyl));
        drop(mix);
        let Some(planned) = blend.fit(song_ms, duration_ms) else { return false };
        let paces = [pace, reader.pace];
        let vinyl = vinyl || reader.vinyl;
        let blend = planned.paced(pace);
        let frames = |ms: u64| ms * s.out_rate as u64 / 1000;
        let length = frames(blend.length_ms);
        let song = Arc::new(Song::of(&reader, s.out_rate, channels, duration_ms));
        if let Ok(mut q) = song.queue.lock() {
            q.tempo = Tempo::entering(frames(blend.enter_ms), &blend, paces, length, s.out_rate, vinyl);
            q.generation = 1;
        }
        // The longest menu choice is sixteen beats. Longer phrases at very
        // slow tempos can be requested later without reserving 35s for every pair.
        let reserve = (u64::from(s.out_rate) * 16).max(frames(u64::from(blend.loop_ms)) + 1);
        let phrase = Phrase::new(s.out_rate, channels, length.min(reserve));
        let next = Next { song: song.clone(), planned, blend, paces, vinyl, leave: frames(blend.leave_ms), length, at: 0, wait_for_input: false, bypassed: false };
        let Ok(mut mix) = s.shared.mix.lock() else { return false };
        if mix.is_mixing() {
            return false;
        }
        let Ok(mut q) = mix.song.queue.lock() else { return false };
        let old_phrase = q.phrase.replace(phrase);
        drop(q);
        let old = mix.next.replace(next);
        drop(mix);
        drop(old_phrase);
        if let Some(old) = old {
            old.song.stop();
        }
        let out_rate = s.out_rate;
        thread::spawn(move || run_stream_producer(reader, song, out_rate, channels as u16));
        true
    }

    /// How fast speech is played, from here on. Its pitch stays. `false` where that cannot be changed.
    pub fn set_pace(&self, pace: f32) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return false };
        s.shared.mix.lock().is_ok_and(|mut mix| mix.set_pace(pace.clamp(0.5, 3.)))
    }

    /// Whether a cued blend can start even when it has no lead-in.
    pub fn blend_ready(&self) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return false };
        let Ok(mix) = s.shared.mix.lock() else { return false };
        mix.song.queue.lock().is_ok_and(|q| q.is_ready())
            && mix.next.as_ref().is_some_and(|next| next.song.queue.lock().is_ok_and(|q| q.is_ready()))
    }

    /// Change a cued or already audible transition without replacing the stream.
    /// An editor audition skips any remaining lead-in on its first edit; ordinary
    /// playback keeps the outgoing song's clock until the scheduled handover.
    pub fn update_blend(&self, blend: Blend, audition: bool) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return false };
        s.shared.mix.lock().is_ok_and(|mut mix| s.plan_blend(&mut mix, blend, audition))
    }

    /// Plays the song that is heard at another tempo, and the one that comes after it. The key stays,
    /// and the sound goes on where it is.
    pub fn set_tempo(&self, now: f32, next: f32) {
        self.set_tempo_with(now, next, false);
    }

    /// Like [`Self::set_tempo`], with the pitch moving with the speed when `vinyl` is on.
    pub fn set_tempo_with(&self, now: f32, next: f32, vinyl: bool) {
        let PlayerInner::Stream(s) = &self.inner else { return };
        let Ok(mut mix) = s.shared.mix.lock() else { return };
        let paces = [now, next].map(crate::local::song_pace);
        mix.shown().set_tempo(paces[0], vinyl);
        let Some(coming) = mix.next.as_ref().filter(|n| n.at == 0 && (n.paces != paces || n.vinyl != vinyl)) else { return };
        if let Ok(mut q) = coming.song.queue.lock() {
            q.pace = paces[1];
            q.vinyl = vinyl
        }
        let planned = coming.planned;
        s.plan_blend(&mut mix, planned, false);
    }

    /// Hear just B, retaining the outgoing lane until Undo or the end of the overlap.
    pub fn bypass_blend(&self) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return false };
        let Ok(mut mix) = s.shared.mix.lock() else { return false };
        let Some(next) = mix.next.as_mut().filter(|n| n.at > 0) else { return false };
        if !next.bypassed {
            let Ok(mut q) = next.song.queue.lock() else { return false };
            if q.tempo.speed(q.played) != q.pace as f64 {
                let tempo = q.tempo_at(q.tempo.position(q.played) as u64);
                q.cue(tempo, true);
                next.song.wake.notify_one();
            }
        }
        next.bypassed = true;
        mix.edits += 1;
        true
    }

    /// Drop the outgoing tail after handover. The queue is already on song B.
    pub fn finish_blend(&self) {
        let PlayerInner::Stream(s) = &self.inner else { return };
        let Ok(mut mix) = s.shared.mix.lock() else { return };
        if let Some(next) = mix.next.take_if(|next| next.at > 0) {
            std::mem::replace(&mut mix.song, next.song).stop();
            mix.edits += 1;
            s.shared.mixing.store(false, Ordering::Release);
        }
    }

    /// Moves the song that is heard into another key, and the one that comes after it. The sound
    /// goes on where it is.
    pub fn transpose(&self, now: f32, next: f32) {
        let PlayerInner::Stream(s) = &self.inner else { return };
        let Ok(mix) = s.shared.mix.lock() else { return };
        let coming = mix.next.as_ref().filter(|n| n.at == 0).map(|n| (&n.song, next));
        for (song, shift) in std::iter::once((mix.shown(), now)).chain(coming) {
            if let Ok(mut q) = song.queue.lock() {
                q.retune(shift.clamp(-crate::MAX_SHIFT, crate::MAX_SHIFT));
                song.wake.notify_one()
            }
        }
    }

    /// Changes what the song that is heard is multiplied by, and the one that comes after it.
    pub fn set_gain(&self, now: f32, next: f32) {
        let PlayerInner::Stream(s) = &self.inner else { return };
        let Ok(mix) = s.shared.mix.lock() else { return };
        if let Ok(mut q) = mix.shown().queue.lock() {
            q.gain = now
        }
        if let Some(next_song) = mix.next.as_ref().filter(|n| n.at == 0) {
            if let Ok(mut q) = next_song.song.queue.lock() {
                (q.gain, q.level) = (next, next)
            }
        }
    }

    /// Forgets the song that was to be mixed in. `false` when it already sounds.
    pub fn drop_next(&self) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return true };
        let Ok(mut mix) = s.shared.mix.lock() else { return true };
        if let Some(next) = mix.next.take_if(|next| next.at == 0) {
            next.song.stop();
            if let Ok(mut q) = mix.song.queue.lock() {
                q.phrase = None;
            }
        }
        mix.next.is_none()
    }

    /// The output is within the overlap, including a temporarily bypassed one.
    pub fn is_mixing(&self) -> bool {
        matches!(&self.inner, PlayerInner::Stream(s) if s.shared.mixing.load(Ordering::Acquire))
    }

    /// Whether the incoming song took over since the last call. From then on everything here is
    /// about that song.
    pub fn take_handover(&self) -> bool {
        let PlayerInner::Stream(s) = &self.inner else { return false };
        let now = s.shared.handovers.load(Ordering::Acquire);
        s.seen_handovers.swap(now, Ordering::Relaxed) != now
    }

    /// What takes the sound, for bug reports.
    pub fn backend(&self) -> &'static str {
        let (PlayerInner::Full(FullInner { stream, .. }) | PlayerInner::Stream(StreamInner { stream, .. })) = &self.inner;
        match stream {
            #[cfg(any(test, feature = "lab"))]
            Stream::Silent { .. } => "silent lab output",
            #[cfg(target_os = "linux")]
            Stream::Server(_) => "PulseAudio protocol",
            Stream::Device { .. } => cpal::default_host().id().name(),
        }
    }

    /// `slider` goes from 0 to 1.
    pub fn set_volume(&self, slider: f32) {
        let bits = amplitude(slider).to_bits();
        match &self.inner {
            PlayerInner::Full(f) => f.volume.store(bits, Ordering::Relaxed),
            PlayerInner::Stream(s) => s.shared.volume.store(bits, Ordering::Relaxed),
        }
    }

    pub fn volume(&self) -> f32 {
        let bits = match &self.inner {
            PlayerInner::Full(f) => f.volume.load(Ordering::Relaxed),
            PlayerInner::Stream(s) => s.shared.volume.load(Ordering::Relaxed),
        };
        f32::from_bits(bits)
    }

    /// Updates the six-band equalizer; changes are picked up smoothly by the
    /// realtime callback without restarting playback.
    pub fn set_equalizer(&self, enabled: bool, gains: &[f32; EQ_BANDS]) {
        match &self.inner {
            PlayerInner::Full(f) => f.eq.set(enabled, gains),
            PlayerInner::Stream(s) => s.shared.eq.set(enabled, gains),
        }
    }

    /// Averages all channels into one for every output channel (Glass's mono downmix).
    pub fn set_mono(&self, on: bool) {
        match &self.inner {
            PlayerInner::Full(f) => f.eq.set_mono(on),
            PlayerInner::Stream(s) => s.shared.eq.set_mono(on),
        }
    }

    pub fn position_ms(&self) -> u64 {
        let (heard, rate) = match &self.inner {
            PlayerInner::Full(f) => (&*f.heard, f.out_rate),
            PlayerInner::Stream(s) => (&s.shared.heard, s.out_rate),
        };
        let heard = heard.lock().map_or_else(|e| **e.get_ref(), |h| *h);
        heard.frame(Instant::now(), rate) * 1000 / rate.max(1) as u64
    }

    pub fn total_ms(&self) -> u64 {
        match &self.inner {
            PlayerInner::Full(f) => f.src_frames * 1000 / f.src_rate.max(1) as u64,
            PlayerInner::Stream(s) => s.shared.mix.lock().map_or(0, |mix| mix.shown().duration_ms),
        }
    }

    pub fn is_finished(&self) -> bool {
        match &self.inner {
            PlayerInner::Full(f) => f.finished.load(Ordering::Relaxed),
            PlayerInner::Stream(s) => s.shared.finished.load(Ordering::Relaxed),
        }
    }

    /// The sound server went away, as when PipeWire restarts. Only a new player will be heard.
    pub fn is_lost(&self) -> bool {
        let stream = match &self.inner {
            PlayerInner::Full(f) => &f.stream,
            PlayerInner::Stream(s) => &s.stream,
        };
        match stream {
            #[cfg(any(test, feature = "lab"))]
            Stream::Silent { .. } => false,
            #[cfg(target_os = "linux")]
            Stream::Server(stream) => stream.is_lost(),
            Stream::Device { .. } => self.lost.load(Ordering::Relaxed),
        }
    }

    pub fn stream_error(&self) -> Option<String> {
        match &self.inner {
            PlayerInner::Stream(s) => s.shared.mix.lock().ok()?.shown().queue.lock().ok()?.error.clone(),
            PlayerInner::Full(_) => None,
        }
    }

    pub fn toggle_pause(&self) -> bool {
        match &self.inner {
            PlayerInner::Full(f) => {
                let now = !f.playing.load(Ordering::Relaxed);
                f.playing.store(now, Ordering::Relaxed);
                now
            }
            PlayerInner::Stream(s) => {
                let now = !s.shared.playing.load(Ordering::Relaxed);
                s.shared.playing.store(now, Ordering::Relaxed);
                now
            }
        }
    }

    pub fn pause(&self) {
        match &self.inner {
            PlayerInner::Full(f) => f.playing.store(false, Ordering::Relaxed),
            PlayerInner::Stream(s) => s.shared.playing.store(false, Ordering::Relaxed),
        }
    }

    pub fn resume(&self) {
        match &self.inner {
            PlayerInner::Full(f) => f.playing.store(true, Ordering::Relaxed),
            PlayerInner::Stream(s) => s.shared.playing.store(true, Ordering::Relaxed),
        }
    }

    /// Fades the current output to silence without cutting the waveform, then
    /// waits up to `wait` for the audio callback to reach zero gain.
    pub fn fade_out(&self, wait: Duration) {
        match &self.inner {
            PlayerInner::Full(f) => f.playing.store(false, Ordering::Relaxed),
            PlayerInner::Stream(s) => s.shared.playing.store(false, Ordering::Relaxed),
        }
        let start = Instant::now();
        while start.elapsed() < wait {
            let gain = match &self.inner {
                PlayerInner::Full(f) => f32::from_bits(f.gain.load(Ordering::Relaxed)),
                PlayerInner::Stream(s) => f32::from_bits(s.shared.gain.load(Ordering::Relaxed)),
            };
            if gain <= 0.001 {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn seek_ms(&self, ms: u64) -> Result<(), String> {
        // Not the frame before it, or the line of lyrics before this one would show up.
        let frames = |ms: u64, rate: u32| (ms * rate as u64).div_ceil(1000);
        match &self.inner {
            PlayerInner::Full(f) => {
                let total_out = f.src_frames * f.out_rate as u64 / f.src_rate as u64;
                let frame = frames(ms, f.out_rate).min(total_out);
                f.position.store(frame, Ordering::Relaxed);
                *f.heard.lock().map_err(|_| "audio position unavailable")? = Heard::new(frame);
                f.finished.store(false, Ordering::Relaxed);
                Ok(())
            }
            PlayerInner::Stream(s) => {
                let mut mix = s.shared.mix.lock().map_err(|_| "audio queue unavailable")?;
                let target = frames(ms, s.out_rate);
                let total = match mix.shown().duration_ms {
                    0 => target,
                    ms => ms * s.out_rate as u64 / 1000,
                };
                let target = target.min(total);
                mix.seek(target)?;
                s.shared.mixing.store(false, Ordering::Release);
                *s.shared.heard.lock().map_err(|_| "audio position unavailable")? = Heard::new(target);
                s.shared.finished.store(false, Ordering::Relaxed);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod clicks {
    use super::*;
    use std::collections::HashMap;
    use std::sync::mpsc;

    pub(super) static TAPES: std::sync::LazyLock<Mutex<HashMap<String, Tape>>> = std::sync::LazyLock::new(Default::default);
    const RATE: u32 = 44_100;
    const TIMEOUT: Duration = Duration::from_secs(60);

    #[derive(Default)]
    pub(super) struct Tape {
        left: Vec<f32>,
        cue: Option<Cue>,
        /// The output waits for a decoder that is late, so a slow computer leaves no gaps.
        patient: bool,
        /// The frames where a blend had begun and was over, in turns.
        pub(super) blends: Vec<usize>,
    }

    struct Cue {
        frame: usize,
        reached: mpsc::Sender<usize>,
        resume: mpsc::Receiver<()>,
    }

    impl Tape {
        pub(super) fn extend(&mut self, buffer: &[f32]) {
            self.left.extend(buffer.iter().step_by(2).copied());
            if let Some(cue) = self.cue.take_if(|cue| self.left.len() >= cue.frame) {
                let _ = cue.reached.send(self.left.len());
                let _ = cue.resume.recv_timeout(TIMEOUT);
            }
        }
    }

    pub(super) fn wait_for_decoder(title: &str, shared: &StreamShared, samples: usize) {
        {
            let mut tapes = TAPES.lock().unwrap();
            let tape = tapes.entry(title.to_owned()).or_default();
            if shared.mixing.load(Ordering::Acquire) != (tape.blends.len() % 2 == 1) {
                tape.blends.push(tape.left.len())
            }
            if !tape.patient {
                return;
            }
        }
        let late = || {
            let Ok(mix) = shared.mix.lock() else { return false };
            let late = mix.song.queue.lock().is_ok_and(|q| q.samples.len() < samples && !q.eof && !q.stop);
            late
        };
        let start = Instant::now();
        while late() && start.elapsed() < TIMEOUT {
            thread::sleep(Duration::from_millis(1))
        }
    }

    /// Run a player command between two output buffers, after `ms` of recorded audio.
    /// The callback holds TAPES until the command returns, so don't read the tape in `command`.
    pub(super) fn after(title: &str, ms: usize, command: impl FnOnce()) -> usize {
        let (reached, recorded) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        {
            let mut tapes = TAPES.lock().unwrap();
            let tape = tapes.entry(title.to_owned()).or_default();
            let frame = tape.left.len() + RATE as usize * ms / 1000;
            tape.cue = Some(Cue { frame, reached, resume: paused });
        }
        let frames = recorded.recv_timeout(TIMEOUT).unwrap_or_else(|e| panic!("{title}: no audio callback: {e}"));
        command();
        resume.send(()).expect("audio callback timed out waiting for the command");
        frames
    }

    pub(super) fn heard(title: &str) -> Vec<f32> {
        TAPES.lock().unwrap()[title].left.clone()
    }

    pub fn wav(rate: u32, channels: u16, samples: impl Iterator<Item = f32>) -> StreamDecoder {
        let samples: Vec<u8> = samples.flat_map(|x| ((x * 32_767.) as i16).to_le_bytes()).collect();
        let mut wav = b"RIFF".to_vec();
        wav.extend((samples.len() as u32 + 36).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0");
        wav.extend(channels.to_le_bytes());
        wav.extend([rate, rate * 2 * channels as u32].map(u32::to_le_bytes).concat());
        wav.extend((channels * 2).to_le_bytes());
        wav.extend(b"\x10\0data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        StreamDecoder::open(Box::new(std::io::Cursor::new(wav)), "wav").unwrap()
    }
    fn tone() -> impl Iterator<Item = f32> {
        (0..RATE * 4).map(|n| (n as f32 * std::f32::consts::TAU * 220. / RATE as f32).sin() * 0.9)
    }
    /// What a listener does to a song, while it is loud.
    fn listen(player: Player, title: &str) {
        after(title, 250, || player.seek_ms(2_003).unwrap());
        after(title, 200, || player.set_volume(0.2));
        after(title, 50, || player.set_volume(1.));
        after(title, 200, || player.pause());
        // Into the fade of the pause.
        after(title, 30, || player.seek_ms(1_001).unwrap());
        after(title, 200, || player.set_volume(0.));
        let muted = after(title, 50, || player.resume());
        after(title, 200, || {});
        let heard = heard(title);
        assert!(heard.iter().any(|x| *x > 0.85), "it was loud");
        let jump = heard.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
        assert!(jump < 0.04, "a jump of {jump}, and the tone itself makes steps of 0.028");
        let rest = heard[muted..].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(rest < 1e-3, "muted while paused, and still {rest} on");
    }

    #[test]
    fn nothing_a_listener_does_to_a_song_clicks() {
        listen(Player::play_decoder(wav(RATE, 1, tone()), 0, None, Default::default(), 1., "song").unwrap(), "song")
    }
    #[test]
    fn nor_to_the_voice_of_the_dj() {
        listen(Player::play_owned(tone().collect(), RATE, 1, None, Default::default(), 1., "voice").unwrap(), "voice")
    }

    #[test]
    fn a_song_changes_its_key_while_it_plays() {
        let title = "key";
        let song = || wav(RATE, 1, (0..RATE * 30).map(|n| (n as f64 * std::f64::consts::TAU * 220. / RATE as f64).sin() as f32 * 0.6));
        TAPES.lock().unwrap().entry(title.to_owned()).or_default().patient = true;
        let out = Player::play_decoder(song().transposed(7.), 0, None, Default::default(), 1., title).unwrap();
        // A tone goes through zero twice in every period.
        let hz = |from: usize| {
            let heard = heard(title);
            let part = &heard[from..from + RATE as usize / 5];
            assert!(part.iter().any(|x| *x > 0.5), "it is as loud as before");
            part.windows(2).filter(|w| (w[0] < 0.) != (w[1] < 0.)).count() as f32 * 2.5
        };
        let mut last = 7.;
        for semitones in [0., -5., 12., 0.] {
            let frame = after(title, 320, || {
                let at = out.position_ms();
                out.transpose(semitones, 0.);
                assert_eq!(out.position_ms(), at);
            });
            let there = |st: f32| 220. * (st / 12.).exp2();
            assert!((hz(frame - RATE as usize / 5) - there(last)).abs() < 8., "before {semitones}");
            // A slow computer needs a moment for the new key.
            let mut now = 0.;
            for _ in 0..20 {
                let end = after(title, 280, || {});
                now = hz(end - RATE as usize / 5);
                if (now - there(semitones)).abs() < 8. {
                    break;
                }
            }
            assert!((now - there(semitones)).abs() < 8., "after {semitones}: {now}");
            last = semitones
        }
        let mut place = 0;
        let end = after(title, 60, || place = out.position_ms());
        let heard = heard(title);
        // The place in the song did not move, so in its own key it is what it would have been there.
        let place = place * RATE as u64 / 1000;
        let as_recorded = |rest: u64| {
            (1..2000).all(|n| {
                let own = ((place + rest - n) as f64 * std::f64::consts::TAU * 220. / RATE as f64).sin() as f32 * 0.6;
                (own - heard[end - n as usize]).abs() < 0.03
            })
        };
        assert!((0..=RATE as u64 / 1000).any(as_recorded), "it is somewhere else in the song");
        let jump = heard.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
        assert!(jump < 0.08, "a jump of {jump}, and the highest tone makes steps of 0.04");
        out.seek_ms(29_900).unwrap();
        let start = Instant::now();
        while !out.is_finished() {
            assert!(start.elapsed() < TIMEOUT, "it comes to its end");
            thread::sleep(Duration::from_millis(5))
        }
    }

    #[test]
    fn the_position_is_what_is_heard_and_not_what_was_sent() {
        let (start, ms) = (Instant::now(), Duration::from_millis);
        let mut heard = Heard::default();
        // An output that keeps 80 ms, and takes 10 more every 10 ms.
        heard.took(48 * 80, 48 * 80, start, Some(ms(0)), 48_000);
        for n in 1..50 {
            heard.took(48 * (80 + 10 * n), 480, start + ms(10 * n), Some(ms(70)), 48_000);
            for later in [0, 4, 9] {
                let at = 10 * n + later;
                assert!(heard.frame(start + ms(at), 48_000).abs_diff(48 * at) <= 1, "{at} ms");
            }
        }
        // Paused, it comes to the end of what was sent and stays there.
        assert_eq!(heard.frame(start + ms(5000), 48_000), 48 * 570);
        // The old place is still heard for a while after a seek.
        heard = Heard::new(48 * 200);
        assert_eq!(heard.frame(start, 48_000), 48 * 200);
        heard.took(48 * 210, 480, start, Some(ms(90)), 48_000);
        assert_eq!([50, 90, 95, 100].map(|t| heard.frame(start + ms(t), 48_000) / 48), [200, 200, 205, 210]);
        // At twice the speed as much of the podcast is still to come as goes by meanwhile.
        heard = Heard { faster: 1., ..Heard::new(0) };
        heard.took(48 * 400, 480, start, Some(ms(90)), 48_000);
        assert_eq!([0, 50, 100].map(|t| heard.frame(start + ms(t), 48_000) / 48), [200, 300, 400]);
        // Another song begins at its own place.
        heard.took(48 * 5, 480, start + ms(10), Some(ms(90)), 48_000);
        assert_eq!(heard.frame(start + ms(20), 48_000), 48 * 5);
    }

    #[test]
    fn only_errors_that_end_the_stream_count_as_a_lost_device() {
        for (kind, lost) in [
            (cpal::ErrorKind::DeviceNotAvailable, true),
            (cpal::ErrorKind::StreamInvalidated, true),
            (cpal::ErrorKind::HostUnavailable, true),
            (cpal::ErrorKind::DeviceChanged, false),
            (cpal::ErrorKind::RealtimeDenied, false),
            (cpal::ErrorKind::Xrun, false),
        ] {
            let flag = Arc::new(AtomicBool::new(false));
            on_stream_error(&flag)(cpal::Error::new(kind));
            assert_eq!(flag.load(Ordering::Relaxed), lost, "{kind:?}");
        }
    }
}

#[cfg(test)]
mod blends {
    use super::clicks::{after, heard, wav};
    use super::*;
    use crate::{EqBlend, FilterBlend, VolumeBlend};

    const RATE: u32 = 44_100;

    fn blend(volume: VolumeBlend) -> Blend {
        Blend { leave_ms: 1000, enter_ms: 500, length_ms: 600, speed: 1., volume, eq: EqBlend::None, filter: FilterBlend::None, ..Default::default() }
    }
    fn wait(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(60), "waited in vain: {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn live_edits_change_the_samples_without_a_second_handover() {
        let title = "live mix";
        // A's first beat is quieter than the rest. B gets louder after 2 seconds.
        let song = |at: u32, low, high| wav(RATE, 1, (0..RATE * 5).map(move |i| {
            if i < RATE * at / 1000 { low } else { high }
        }));
        let out = Player::play_decoder(song(700, 0.1, 0.3), 0, None, Default::default(), 1., title).unwrap();
        let mut b = Blend { leave_ms: 500, length_ms: 2400, ..blend(VolumeBlend::Cut) };
        assert!(out.blend_into(song(2000, 0.2, 0.4), 0, b));
        wait("handover", || out.take_handover());
        let edit = |b| {
            let frame = after(title, 80, || {
                let at = out.position_ms();
                assert!(out.update_blend(b, false));
                assert_eq!(out.position_ms(), at);
            });
            after(title, 60, || {});
            let tape = heard(title);
            assert!(!out.take_handover() && out.is_mixing());
            assert!(tape[frame..frame + 2000].windows(2).all(|p| (p[1] - p[0]).abs() < 0.01));
            tape[frame + 2000]
        };
        after(title, 300, || {});
        b.loop_ms = 100;
        assert!((edit(b) - 0.1).abs() < 0.01, "the loop reuses the first beat");
        b.loop_ms = 0;
        assert!((edit(b) - 0.3).abs() < 0.01);
        b.echo_ms = 60;
        b.echo_amount = 0.5;
        assert!((edit(b) - 0.45).abs() < 0.01, "the delay is already warm");
        b.echo_amount = 0.;
        b.volume = VolumeBlend::Overlap;
        assert!((edit(b) - 0.5).abs() < 0.01);
        b.enter_ms = 1800;
        b.speed = 1.05;
        let before = out.position_ms();
        assert!(out.update_blend(b, false));
        wait("retimed song", || out.position_ms() > before + 1200);
        after(title, 100, || {});
        let tape = heard(title);
        assert!((tape.last().unwrap() - 0.7).abs() < 0.03, "last frame: {:?}", tape.last());
        assert!(tape[tape.len() - 4410..].iter().all(|&x| x > 0.45), "no silent gap");
        assert!(out.bypass_blend());
        after(title, 70, || {});
        assert!((heard(title).last().unwrap() - 0.4).abs() < 0.03);
        assert!(out.update_blend(b, false));
        after(title, 70, || {});
        assert!((heard(title).last().unwrap() - 0.7).abs() < 0.03);
        out.finish_blend();
        after(title, 70, || {});
        assert!(!out.take_handover() && !out.is_mixing());
        assert!((heard(title).last().unwrap() - 0.4).abs() < 0.03);
    }

    #[test]
    fn moving_a_loop_keeps_its_phase_and_the_dry_playhead() {
        let title = "live loop";
        let period = RATE / 10;
        let wave = |i: u32| 0.4 + 0.1 * (std::f32::consts::TAU * i as f32 / period as f32).sin();
        let a = wav(RATE, 1, (0..RATE * 7).map(|i| match i.checked_sub(RATE) {
            Some(j) if j < period => wave(j),
            Some(_) => 0.6,
            None => 0.2,
        }));
        let out = Player::play_decoder(a, 0, None, Default::default(), 1., title).unwrap();
        let mut b = Blend { leave_ms: 500, length_ms: 4000, loop_ms: 100, ..blend(VolumeBlend::Cut) };
        assert!(out.blend_into(wav(RATE, 1, (0..RATE * 7).map(|_| 0.)), 0, b));
        wait("handover", || out.take_handover());
        after(title, 350, || {});
        let start = after(title, 10, || {
            for i in 1..=20 {
                b.leave_ms = 500 + i * 25;
                assert!(out.update_blend(b, false));
            }
        });
        let mut elapsed = 0;
        let end = after(title, 220, || elapsed = out.position_ms() - b.enter_ms);
        let tape = heard(title);
        assert!(tape[start..end].iter().all(|x| *x > 0.1));
        let clock = elapsed * u64::from(RATE) / 1000;
        for i in 1..=period {
            let phase = (clock as u32 - i) % period;
            if phase > RATE / 200 {
                let sample = tape[end - i as usize];
                assert!((sample - wave(phase)).abs() < 0.03, "phase {phase}, heard {sample}");
            }
        }
        b.loop_ms = 0;
        assert!(out.update_blend(b, false));
        after(title, 80, || {});
        assert!((heard(title).last().unwrap() - 0.6).abs() < 0.03);
        assert!(out.is_mixing() && !out.take_handover());
    }

    #[test]
    fn two_songs_at_another_tempo_stay_on_the_beat() {
        // A short sound every half second, from 100 ms on.
        let beats = |hz: f32| wav(RATE, 1, (0..RATE * 20).map(move |i| match (i + RATE / 2 - RATE / 10) % (RATE / 2) {
            n if n < RATE / 100 => (n as f32 * std::f32::consts::TAU * hz / RATE as f32).sin() * 0.6,
            _ => 0.,
        }));
        thread::scope(|scope| {
            for later in [false, true] {
                scope.spawn(move || {
                    let title = &format!("beats {later}");
                    let [a, b] = [beats(900.), beats(1500.)];
                    let (a, b) = if later { (a, b) } else { (a.paced(1.25), b.paced(0.8)) };
                    let out = Player::play_decoder(a, 0, None, Default::default(), 1., title).unwrap();
                    let blend = Blend { leave_ms: 2000, enter_ms: 500, length_ms: 2000, bars: 1, ..blend(VolumeBlend::Overlap) };
                    assert!(out.blend_into(b, 0, blend));
                    if later {
                        out.set_tempo(1.25, 0.8);
                    }
                    let blends = || super::clicks::TAPES.lock().unwrap().get(title).map_or(vec![], |tape| tape.blends.clone());
                    wait("the end of the blend", || blends().len() == 2);
                    let [from, to] = blends()[..] else { unreachable!() };
                    assert!((to - from).abs_diff(RATE as usize * 8 / 5) < RATE as usize / 50, "it lasts as long as its beats: {}", to - from);
                    // Both sound together, 400 ms from one time to the next. Far from its own tempo
                    // a sound comes up to 10 ms early or late.
                    let wrong = |tape: &[f32], step: usize| {
                        let loud: Vec<usize> = (0..tape.len()).filter(|n| tape[*n].abs() > 0.2).collect();
                        let off = |n: &&usize| (**n - loud[0]) % step;
                        let wrong = loud.iter().find(|n| (RATE as usize / 40..step - RATE as usize / 66).contains(&off(n)));
                        (loud.len() < 400 || wrong.is_some()).then(|| format!("{title}, every {step}: {} loud, {:?}", loud.len(), wrong.map(|n| off(&n))))
                    };
                    assert_eq!(wrong(&heard(title)[from + 4000..to - 2000], RATE as usize * 2 / 5), None);
                    // It does not have to wait until the song is back at its own tempo. A slow computer
                    // needs a moment.
                    after(title, 0, || out.set_tempo(1.5, 1.));
                    after(title, 200, || {});
                    let mut off = None;
                    for _ in 0..4 {
                        let end = after(title, 1200, || {});
                        off = wrong(&heard(title)[end - RATE as usize * 6 / 5..end], RATE as usize / 3);
                        if off.is_none() {
                            break;
                        }
                    }
                    assert_eq!(off, None);
                    let (mut place, mut gone) = (0, 0);
                    let start = after(title, 0, || place = out.position_ms());
                    let end = after(title, 1000, || gone = out.position_ms() - place);
                    let should = (end - start) as u64 * 1500 / u64::from(RATE);
                    assert!(gone.abs_diff(should) < 100, "{gone} of {should} ms");
                });
            }
        });
    }

    #[test]
    fn the_incoming_song_starts_on_the_right_frame() {
        // Same format, and another rate with other channels.
        for (rate, channels) in [(RATE, 1), (48_000, 2)] {
            let title = format!("impulses {rate}");
            let impulse = |rate: u32, channels: u32, ms: u32| {
                (0..rate * 3 * channels).map(move |n| if n / channels == rate / 1000 * ms { 0.8 } else { 0. })
            };
            // At 44.1 kHz a millisecond is no whole number of frames, so `rate / 1000 * ms` is a bit early.
            let first = wav(RATE, 1, impulse(RATE, 1, 700));
            let player = Player::play_decoder(first, 0, None, Default::default(), 1., &title).unwrap();
            assert!(player.blend_into(wav(rate, channels, impulse(rate, channels as u32, 800)), 0, blend(VolumeBlend::Overlap)));
            wait("the start of the blend", || player.take_handover());
            wait("the end of the blend", || !player.is_mixing());
            let heard = heard(&title);
            let peaks: Vec<usize> = (1..heard.len() - 1)
                .filter(|&n| heard[n] > 0.3 && heard[n] >= heard[n - 1] && heard[n] > heard[n + 1])
                .collect();
            assert_eq!(peaks.len(), 2, "{peaks:?}");
            // 1000 ms - the first impulse, + the second one - 500 ms.
            let second = (rate / 1000 * 800) as f64 * RATE as f64 / rate as f64;
            let expected = 44_100. - (44 * 700) as f64 + second - 22_050.;
            let distance = (peaks[1] - peaks[0]) as f64;
            assert!((distance - expected).abs() <= 1., "{distance} instead of {expected}");
        }
    }

    #[test]
    fn nothing_clicks_during_a_blend() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Then {
            Listen,
            Pause,
            SeekEarly,
            SeekLate,
            EndEarly,
        }
        let play = |volume: VolumeBlend, then: Then| {
            let title = format!("{volume:?} {then:?}");
            let tone = |hz: f32, ms: u32| {
                (0..RATE * ms / 1000).map(move |n| (n as f32 * std::f32::consts::TAU * hz / RATE as f32).sin() * 0.45)
            };
            let first = wav(RATE, 1, tone(220., if then == Then::EndEarly { 1201 } else { 4000 }));
            let second = wav(RATE, 1, tone(330., 3000));
            let player = Player::play_decoder(first, 4000, None, Default::default(), 1., &title).unwrap();
            let blend = Blend { eq: EqBlend::BassSwap, filter: FilterBlend::LowPass, ..blend(volume) };
            assert!(player.blend_into(second, 0, blend));
            wait("the start", || player.is_mixing());
            match then {
                Then::Listen | Then::EndEarly => {}
                Then::Pause => {
                    after(&title, 100, || player.pause());
                    after(&title, 250, || {});
                    let at = player.position_ms();
                    after(&title, 50, || {});
                    assert!(player.is_mixing() && player.position_ms() == at, "both wait");
                    player.resume();
                }
                Then::SeekEarly | Then::SeekLate => {
                    let (delay, target) = if then == Then::SeekEarly { (100, 2010) } else { (400, 1510) };
                    after(&title, delay, || {
                        assert!(player.is_mixing() && player.take_handover(), "{title}");
                        player.seek_ms(target).unwrap();
                        assert!(!player.is_mixing());
                        assert_eq!((player.total_ms(), player.position_ms()), (3000, target));
                    });
                }
            }
            wait("the end", || !player.is_mixing());
            if matches!(then, Then::Listen | Then::Pause | Then::EndEarly) {
                assert!(player.take_handover() && player.total_ms() == 3000);
            }
            after(&title, 250, || {});
            let heard = heard(&title);
            assert!(heard[heard.len() - 2000..].iter().any(|x| *x > 0.4), "{title}: it goes on");
            let jump = heard.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
            assert!(jump < 0.045, "{title}: a jump of {jump}, and both tones together make steps of 0.036");
        };
        // Each case also runs an output thread and two decoders.
        for batch in VolumeBlend::ALL.chunks(2) {
            thread::scope(|scope| {
                for &volume in batch {
                    for then in [Then::Listen, Then::Pause, Then::SeekEarly, Then::SeekLate, Then::EndEarly] {
                        scope.spawn(move || play(volume, then));
                    }
                }
            });
        }
    }

    fn start(reader: StreamDecoder, tempo: Option<Tempo>) -> Arc<Song> {
        let song = Arc::new(Song::new(RATE, 1, reader.duration_ms, reader.shift));
        if let Some(tempo) = tempo {
            let mut q = song.queue.lock().unwrap();
            (q.pace, q.vinyl) = (tempo.rest(), tempo.vinyl);
            (q.tempo, q.generation) = (tempo, 1);
        }
        let ours = song.clone();
        thread::spawn(move || run_stream_producer(reader, song, RATE, 1));
        wait("the decoder", || ours.queue.lock().unwrap().is_ready());
        ours
    }
    #[test]
    fn vinyl_tempo_moves_pitch_with_speed() {
        let tone = (0..RATE * 8).map(|n| (n as f64 * std::f64::consts::TAU * 220. / RATE as f64).sin() as f32 * 0.5);
        for pace in [0.5, 1.25] {
            let song = start(wav(RATE, 1, tone.clone()), Some(Tempo::vinyl(0, pace)));
            let mut mix = Mix::new(song.clone(), 1);
            let mut blender = Blender::new(RATE, 1);
            let out = play(&mut mix, &mut blender, (RATE as f32 * 0.8) as usize);
            let ups = out.windows(2).filter(|w| w[0] < 0. && w[1] >= 0.).count() as f32;
            let measured = ups * RATE as f32 / out.len() as f32;
            assert!((mix.position() as f64 - 0.8 * RATE as f64 * pace as f64).abs() < 100., "{pace}: {}", mix.position());
            assert!((measured - 220. * pace).abs() < 6., "{pace}: {measured} Hz at {}", mix.position());
        }
    }

    #[test]
    fn speech_goes_faster_from_where_it_is() {
        let tone = || (0..RATE * 20).map(|n| (n as f32 * std::f32::consts::TAU * 220. / RATE as f32).sin() * 0.5);
        let song = start(wav(RATE, 1, tone()), None);
        let mut mix = Mix::new(song.clone(), 1);
        let mut blender = Blender::new(RATE, 1);
        let ready = |song: &Arc<Song>| wait("the decoder", || song.queue.lock().unwrap().is_ready());
        play(&mut mix, &mut blender, RATE as usize);
        for (pace, from) in [(2., 1.), (0.5, 3.), (1., 3.5)] {
            assert!(mix.set_pace(pace));
            ready(&song);
            assert!((mix.position() as f64 / RATE as f64 - from).abs() < 0.001, "it goes on at the same place");
            let out = play(&mut mix, &mut blender, RATE as usize);
            let ups = out[2000..].windows(2).filter(|w| w[0] < 0. && w[1] >= 0.).count() as f64 * RATE as f64 / (out.len() - 2000) as f64;
            assert!((ups - 220.).abs() < 5., "{pace}: {ups} Hz");
            assert!((mix.position() as f64 / RATE as f64 - from - pace as f64).abs() < 0.001, "{pace}: {}", mix.position());
        }
        // A seek keeps the speed.
        assert!(mix.set_pace(1.5));
        mix.seek(10 * RATE as u64).unwrap();
        ready(&song);
        play(&mut mix, &mut blender, RATE as usize);
        assert!((mix.position() as f64 / RATE as f64 - 11.5).abs() < 0.001);
    }
    #[test]
    fn a_song_changes_its_tempo_while_it_plays() {
        let tone = (0..RATE * 40).map(|n| (n as f32 * std::f32::consts::TAU * 220. / RATE as f32).sin() * 0.5);
        let song = start(wav(RATE, 1, tone), None);
        let mut mix = Mix::new(song.clone(), 1);
        let mut blender = Blender::new(RATE, 1);
        let there = |pace: f32| wait("the new tempo", || {
            let q = song.queue.lock().unwrap();
            q.tempo.rest() == pace && !q.retiming && q.samples.len() > RATE as usize / 2
        });
        play(&mut mix, &mut blender, RATE as usize);
        for pace in [1.2, 0.7, 1.] {
            let from = mix.position();
            song.set_tempo(pace, false);
            there(pace);
            assert!(mix.position().abs_diff(from) <= 1, "it goes on at the same place");
            let out = play(&mut mix, &mut blender, RATE as usize);
            assert!((mix.position() as f32 - from as f32 - pace * RATE as f32).abs() < 3.);
            let ups = out.windows(2).filter(|w| w[0] < 0. && w[1] >= 0.).count();
            assert!(ups.abs_diff(220) < 3, "{pace}: {ups} Hz");
            let quiet = out.chunks(441).map(|c| c.iter().fold(0f32, |m, x| m.max(x.abs()))).fold(f32::MAX, f32::min);
            assert!(quiet > 0.45, "{pace}: as quiet as {quiet}");
        }
        // A slider sends more of them than a decoder can follow.
        for n in 1..=100 {
            song.set_tempo(1. + n as f32 * 0.004, false);
            play(&mut mix, &mut blender, 220);
        }
        there(1.4);
        // A seek keeps the tempo, and so does another key.
        mix.seek(30 * RATE as u64).unwrap();
        wait("the decoder", || song.queue.lock().unwrap().is_ready());
        song.queue.lock().unwrap().retune(12.);
        song.wake.notify_one();
        wait("the new key", || !song.queue.lock().unwrap().retiming);
        let out = play(&mut mix, &mut blender, RATE as usize);
        assert!((mix.position() as f32 - 31.4 * RATE as f32).abs() < 3.);
        let ups = out[4410..].windows(2).filter(|w| w[0] < 0. && w[1] >= 0.).count();
        assert!(ups.abs_diff(396) < 4, "{ups} in 0.9 seconds");
        // The end is where it was.
        mix.seek(39 * RATE as u64).unwrap();
        wait("the end", || song.queue.lock().unwrap().eof);
        let left = song.queue.lock().unwrap().samples.len();
        assert!(left.abs_diff((RATE as f32 / 1.4) as usize) < 5, "{left} frames");
    }
    /// Plays without a clock.
    fn play(mix: &mut Mix, blender: &mut Blender, frames: usize) -> Vec<f32> {
        let mut out = vec![0.; frames];
        let mut done = 0;
        let start = Instant::now();
        while done < frames {
            assert!(start.elapsed() < Duration::from_secs(10), "the decoder never came");
            match mix.fill(&mut out[done..], blender) {
                0 => thread::sleep(Duration::from_millis(1)),
                n => done += n,
            }
        }
        out
    }
    fn next(song: Arc<Song>, blend: Blend) -> Next {
        Next { song, planned: blend, blend, paces: [1.; 2], vinyl: false, leave: 44_100, length: 22_050, at: 0, wait_for_input: false, bypassed: false }
    }

    #[test]
    fn the_position_in_the_song_is_right_at_another_speed_and_the_old_song_is_freed() {
        // The sound itself tells where it is from.
        let count = |rate: u32, secs: u32| (0..rate * secs).map(|n| (n % 30_000) as f32 / 32_767. + 1e-5);
        for rate in [RATE, 48_000] {
            let first = start(wav(RATE, 1, count(RATE, 3)), None);
            let old = Arc::downgrade(&first);
            let mut mix = Mix::new(first, 1);
            let mut blender = Blender::new(RATE, 1);
            let song = start(wav(rate, 1, count(rate, 20)), Some(Tempo::matched(22_050, 1.05, [1.; 2], 22_050, RATE)));
            mix.next = Some(next(song, blend(VolumeBlend::Cut)));
            play(&mut mix, &mut blender, 44_100 + 12_000);
            assert!(mix.is_mixing() && mix.handovers == 1);
            assert!(mix.position().abs_diff(22_050 + 12_600) <= 1);
            for _ in 0..1100 {
                let expected = {
                    let q = mix.shown().queue.lock().unwrap();
                    q.tempo.position(q.played) * rate as f64 / RATE as f64 % 30_000.
                };
                let heard = play(&mut mix, &mut blender, 441)[0] as f64 * 32_767.;
                if expected < 29_998. && expected > 1. {
                    assert!((heard - expected).abs() < 1., "at {heard}, not at {expected}");
                }
            }
            assert!(!mix.is_mixing() && mix.next.is_none());
            // Half a second at 1.05 and eight that come down from there: 0.025 + 0.2 seconds ahead.
            let played = 12_000 + 1100 * 441;
            assert!(mix.position().abs_diff(22_050 + played + RATE as u64 * 225 / 1000) <= 1);
            wait("the old song to be freed", || old.strong_count() == 0);
        }
    }

    #[test]
    fn every_song_has_a_level_of_its_own_also_while_two_of_them_sound() {
        let flat = |level: f32| wav(RATE, 1, (0..RATE * 6).map(|_| level));
        let first = start(flat(0.5), None);
        let second = start(flat(0.1), Some(Tempo::normal(0)));
        for (song, gain) in [(&first, 0.4), (&second, 2.)] {
            let mut q = song.queue.lock().unwrap();
            (q.gain, q.level) = (gain, gain);
        }
        let mut mix = Mix::new(first, 1);
        mix.next = Some(next(second, blend(VolumeBlend::Linear)));
        let mut blender = Blender::new(RATE, 1);
        // Both come out at 0.2, and so does what they make together.
        let heard = play(&mut mix, &mut blender, 44_100 + 22_050 + 4410);
        assert!(mix.handovers == 1 && mix.next.is_none());
        assert!(heard.iter().all(|x| (x - 0.2).abs() < 1e-3), "{:?}", heard.iter().find(|x| (*x - 0.2).abs() >= 1e-3));
        // A change comes slowly, and stays.
        mix.song.queue.lock().unwrap().gain = 1.;
        let heard = play(&mut mix, &mut blender, 66_150);
        let step = heard.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
        assert!(step < 1e-5 && heard[4410] > 0.18, "{step}");
        assert!((heard[66_149] - 0.1).abs() < 1e-3, "{}", heard[66_149]);
        mix.song.stop();
    }

    #[test]
    fn a_seek_drops_one_song_and_a_place_that_was_missed_starts_none() {
        let silence = || wav(RATE, 1, (0..RATE * 4).map(|_| 0.));
        let mut blender = Blender::new(RATE, 1);
        for (played, stays) in [(44_200, 1), (44_100 + 11_100, 1)] {
            let songs = [start(silence(), None), start(silence(), Some(Tempo::normal(0)))];
            let weak = songs.each_ref().map(Arc::downgrade);
            let [first, second] = songs;
            let mut mix = Mix::new(first, 1);
            mix.next = Some(next(second, blend(VolumeBlend::Smooth)));
            play(&mut mix, &mut blender, played);
            assert!(mix.is_mixing());
            mix.seek(60_000).unwrap();
            assert!(mix.next.is_none() && mix.position() == 60_000);
            assert!(std::ptr::eq(weak[stays].as_ptr(), &*mix.song));
            wait("the other song to be freed", || weak[1 - stays].strong_count() == 0);
            mix.song.stop();
        }
        // Behind the place, and with a decoder that brings nothing.
        let mut mix = Mix::new(start(silence(), None), 1);
        mix.next = Some(next(start(silence(), Some(Tempo::normal(0))), blend(VolumeBlend::Smooth)));
        mix.seek(44_110).unwrap();
        play(&mut mix, &mut blender, 30_000);
        assert!(!mix.is_mixing() && mix.position() == 74_110);
        mix.seek(40_000).unwrap();
        mix.next = Some(next(Arc::new(Song::new(RATE, 1, 4000, 0.)), blend(VolumeBlend::Smooth)));
        play(&mut mix, &mut blender, 30_000);
        assert!(!mix.is_mixing() && mix.handovers == 0 && mix.position() == 70_000);
    }
}

#[test]
fn the_slider_goes_down_like_the_one_of_spotify() {
    assert_eq!((amplitude(0.), amplitude(1.), amplitude(9.)), (0., 1., 1.));
    assert!((amplitude(0.2) - 0.01).abs() < 1e-6 && (amplitude(0.6) - 0.1).abs() < 1e-6);
}

#[test]
fn a_cut_in_the_sound_does_not_click() {
    let tone = |n: usize| (n as f32 * std::f32::consts::TAU * 220. / 44_100.).cos();
    let mut splice = Splice::new(1, 44_100);
    let mut heard = Vec::new();
    let mut play = |splice: &mut Splice, x: f32| {
        let mut frame = [x];
        splice.frame(&mut frame);
        heard.push(frame[0])
    };
    (0..801).for_each(|n| play(&mut splice, tone(n)));
    // The decoder is late, and then goes on somewhere else.
    splice.cut();
    (0..400).for_each(|_| play(&mut splice, 0.));
    splice.cut();
    let step = 1. / (FADE_SECS * 44_100.);
    (0..8000).for_each(|n| play(&mut splice, tone(n + 57) * (n as f32 * step).min(1.)));
    let jump = heard.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
    assert!(jump < 0.04, "a jump of {jump}, and the tone itself makes steps of 0.03");
    assert!(heard.iter().all(|x| x.abs() <= 1.), "and nothing gets louder than the music");
    assert_eq!(*heard.last().unwrap(), tone(8056), "after that the music is untouched");
}

#[cfg(test)]
#[cfg(test)]
mod channel_tests {
    use super::*;

    #[test]
    fn a_local_six_channel_wav_keeps_the_center_in_stereo() {
        let frame = [0., 0., 0.5, 0., 0., 0.];
        let decoder = clicks::wav(48000, 6, frame.into_iter().cycle().take(6 * 1024));
        assert_eq!(decoder.channels, 6);
        let taps = output_taps(decoder.channels, 2);
        let side = |i: usize| taps[i].sample(|channel| decoder.samples()[channel]);
        assert!(side(0) > 0.);
        assert_eq!(side(0), side(1));
    }

    #[test]
    fn surround_reaches_stereo_and_mono_without_the_subwoofer() {
        let stereo = output_taps(6, 2);
        let mono = output_taps(6, 1);
        for channel in 0..6 {
            let sample = |i| if i == channel { 1. } else { 0. };
            let left = stereo[0].sample(sample);
            let right = stereo[1].sample(sample);
            assert_eq!(left > 0., matches!(channel, 0 | 2 | 4));
            assert_eq!(right > 0., matches!(channel, 1 | 2 | 5));
            assert_eq!(mono[0].sample(sample), (left + right) * 0.5);
        }
        for tap in stereo.iter().chain(&mono) {
            assert!((tap.sample(|_| 1.) - 1.).abs() < 1e-6);
        }
    }

    #[test]
    fn stereo_spreads_over_surround_without_reaching_the_subwoofer() {
        let sample = |taps: &[Tap], i: usize| taps[i].sample(|c| [0.8f32, -0.2][c]);
        let taps = output_taps(2, 8);
        assert_eq!(taps.len(), 8);
        for (i, want) in [
            (0, 0.8),
            (1, -0.2),
            (2, 0.3),
            (3, 0.0),
            (4, 0.8 * std::f32::consts::FRAC_1_SQRT_2),
            (5, -0.2 * std::f32::consts::FRAC_1_SQRT_2),
            (6, 0.8 * std::f32::consts::FRAC_1_SQRT_2),
            (7, -0.2 * std::f32::consts::FRAC_1_SQRT_2),
        ] {
            assert!((sample(&taps, i) - want).abs() < 1e-6, "{i}");
        }
        let mono = output_taps(2, 1);
        assert!((mono[0].sample(|c| [0.8f32, -0.2][c]) - 0.3).abs() < 1e-6);
        let stereo = output_taps(1, 2);
        assert_eq!([0, 1].map(|i| stereo[i].sample(|_| 0.5)), [0.5, 0.5]);
    }
}

mod ring_tests {
    use super::*;

    #[test]
    fn sample_ring_wraps_without_losing_order() {
        let mut ring = SampleRing::with_capacity(5);
        ring.push(&[1., 2., 3.]);
        let mut out = [0.; 2];
        assert_eq!(ring.take(&mut out), 2);
        assert_eq!(out, [1., 2.]);
        ring.push(&[4., 5., 6., 7.]);
        let mut rest = [0.; 8];
        assert_eq!(ring.take(&mut rest), 5);
        assert_eq!(&rest[..5], &[3., 4., 5., 6., 7.]);
        assert!(ring.is_empty());
        ring.push(&[8., 9., 10., 11., 12., 13.]);
        assert_eq!(ring.len(), 5);
        assert_eq!(ring.take(&mut rest), 5);
        assert_eq!(&rest[..5], &[8., 9., 10., 11., 12.]);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn alsa_devices_are_listed_once() {
        let (mic, screen) = ("fifine Microphone, USB Audio", "HDA ATI HDMI, PL2445H");
        let list = [
            (
                "alsa:null",
                "Discard all samples (playback) or generate zero samples (capture)",
            ),
            ("alsa:default", "Default ALSA Output"),
            ("alsa:plughw:CARD=HDMI,DEV=10", screen),
            ("alsa:sysdefault:CARD=Microphone", mic),
            ("alsa:front:CARD=Microphone,DEV=0", mic),
            ("alsa:surround51:CARD=Microphone,DEV=0", mic),
            ("alsa:hdmi:CARD=HDMI,DEV=4", screen),
            ("alsa:hw:CARD=0,DEV=0", mic),
            ("alsa:plughw:CARD=0,DEV=0", mic),
            // Two screens of the same model.
            ("alsa:plughw:CARD=2,DEV=10", screen),
            ("alsa:plughw:CARD=2,DEV=11", screen),
        ];
        let list = list
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .to_vec();
        let ids: Vec<_> = one_way_each(list).into_iter().map(|(id, _)| id).collect();
        assert_eq!(
            ids,
            [
                "alsa:sysdefault:CARD=Microphone",
                "alsa:plughw:CARD=2,DEV=10",
                "alsa:plughw:CARD=2,DEV=11"
            ]
        );
    }
}
