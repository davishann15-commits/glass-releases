//! Mix: tempo, key and beats of songs as Spotify knows them, and how one song goes over into the
//! next in time with both.

use crate::proto::{first_bytes, first_varint, parse_fields};
use crate::{SpClient, SpotifyError};
use rustify_audio::{Blend, Curve, EqBlend, FilterBlend, VolumeBlend};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Kinds of `extended-metadata`.
const BEATS: u64 = 217;
const AUDIO_ATTRIBUTES: u64 = 222;
const WAVEFORM: u64 = 237;
const MIX_STATE: u64 = 225;
/// Tracks per request for tempos.
pub const TEMPO_BATCH: usize = 100;

/// A transition Spotify saved for two neighbouring rows of a mixed playlist.
#[derive(Clone, Debug, PartialEq)]
pub struct MixTransition {
    pub from: String,
    pub to: String,
    pub transition: Transition,
}

/// What Spotify knows of a playlist's Mix: whether it is mixed and the transitions chosen there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaylistMix {
    pub mixed: bool,
    pub transitions: Vec<MixTransition>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tempo {
    pub bpm: f32,
    /// Place on the Camelot wheel, like "8A". Empty when it is not known.
    pub key: String,
    /// Color of that key as 0xRRGGBB.
    pub color: Option<u32>,
}

/// The value of every entity in a batched response, by URI.
pub(crate) fn entries(raw: &[u8]) -> Result<Vec<(String, &[u8])>, SpotifyError> {
    let mut out = Vec::new();
    for array in parse_fields(raw)?.into_iter().filter(|f| f.num == 2 && f.wire == 2) {
        for data in parse_fields(array.bytes)?.into_iter().filter(|f| f.num == 3 && f.wire == 2) {
            let data = parse_fields(data.bytes)?;
            let (Some(uri), Some(any)) = (first_bytes(&data, 2), first_bytes(&data, 3)) else { continue };
            if let Some(value) = first_bytes(&parse_fields(any)?, 2) {
                out.push((String::from_utf8_lossy(uri).into_owned(), value))
            }
        }
    }
    Ok(out)
}

fn parse_tempo(value: &[u8]) -> Option<Tempo> {
    let fields = parse_fields(value).ok()?;
    let bpm = fields.iter().find(|f| f.num == 1 && f.wire == 1).and_then(|f| f.bytes.try_into().ok()).map(f64::from_le_bytes)?;
    if !bpm.is_finite() || bpm <= 0. {
        return None;
    }
    let camelot = first_bytes(&fields, 2).and_then(|key| parse_fields(key).ok()).and_then(|key| first_bytes(&key, 3)).and_then(|c| parse_fields(c).ok()).unwrap_or_default();
    let string = |n| first_bytes(&camelot, n).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or_default();
    Some(Tempo {
        bpm: bpm as f32,
        key: string(1).to_owned(),
        color: string(2).strip_prefix('#').filter(|c| c.len() == 6).and_then(|c| u32::from_str_radix(c, 16).ok()),
    })
}

/// Where the beats of a song are, and what it sounds like between them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    /// Time of every beat in ms, and whether a bar begins with it.
    pub beats: Vec<(u32, bool)>,
    /// Display amplitudes of lows, mids and highs, evenly spread over the song.
    pub wave: Vec<[u8; 3]>,
}

fn parse_beats(value: &[u8]) -> Option<Vec<(u32, bool)>> {
    let fields = parse_fields(value).ok()?;
    let per_bar = first_varint(&fields, 1).filter(|n| (2..=12).contains(n)).unwrap_or(4) as usize;
    let mut beats: Vec<(u32, bool)> = fields
        .iter()
        .filter(|f| f.num == 2 && f.wire == 2)
        .filter_map(|f| {
            let beat = parse_fields(f.bytes).ok()?;
            // Protobuf leaves zeros out, so a song that begins on a beat has no time there.
            let at = beat.iter().find(|f| f.num == 1 && f.wire == 5).map_or(Some(0.), |f| f.bytes.try_into().ok().map(f32::from_le_bytes))?;
            (at.is_finite() && at >= 0.).then(|| ((at * 1000.) as u32, first_varint(&beat, 3) == Some(1)))
        })
        .collect();
    beats.sort_by_key(|b| b.0);
    if !beats.iter().any(|b| b.1) {
        beats.iter_mut().step_by(per_bar).for_each(|b| b.1 = true)
    }
    (beats.len() > 8).then_some(beats)
}

fn parse_wave(value: &[u8]) -> Option<Vec<[u8; 3]>> {
    let fields = parse_fields(value).ok()?;
    let band = |n: u32| {
        let mut rest = first_bytes(&fields, n).unwrap_or_default();
        let mut out: Vec<u64> = Vec::with_capacity(rest.len());
        while let Some(end) = rest.iter().position(|b| b & 0x80 == 0) {
            out.push(rest[..=end].iter().take(9).enumerate().fold(0, |v, (i, b)| v | ((b & 0x7f) as u64) << (7 * i)));
            rest = &rest[end + 1..];
        }
        out
    };
    let bands = [3, 4, 5].map(band);
    let peaks = bands.each_ref().map(|b| b.iter().copied().max().unwrap_or(0));
    if peaks == [0; 3] {
        return None;
    }
    let len = bands.iter().map(Vec::len).max()?;
    // The editor normalizes each frequency band separately, before interpolating
    // samples. Do this once per grid, including when a whole band is silent.
    let level = |i: usize, band: usize| {
        let value = bands[band].get(i).copied().unwrap_or(0) as f64;
        let ratio = value / peaks[band].max(1) as f64;
        (255. * ratio.powf([0.55, 0.8, 1.8][band])).round() as u8
    };
    Some((0..len).map(|i| [0, 1, 2].map(|band| level(i, band))).collect())
}

/// Bars that best match the seconds a transition lasts at `bpm`.
fn bars_for(fade_ms: u64, bpm: f32) -> u8 {
    let beat = if bpm > 0. { 60_000. / bpm } else { 500. };
    (fade_ms as f32 / (beat * 4.)).round().clamp(1., 16.) as u8
}

/// A transition recipe Spotify stores as base64 on the row it starts from.
fn parse_transition_recipe(recipe: &str) -> Option<MixTransition> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(recipe.trim()).ok()?;
    let fields = parse_fields(&bytes).ok()?;
    let timing = parse_fields(first_bytes(&fields, 1)?).ok()?;
    let float = |n: u32| timing.iter().find(|f| f.num == n && f.wire == 5).and_then(|f| <[u8; 4]>::try_from(f.bytes).ok()).map(f32::from_le_bytes);
    let text = |n: u32| first_bytes(&timing, n).and_then(|b| std::str::from_utf8(b).ok()).map(str::to_owned);
    let from = text(10)?;
    let to = text(11)?;
    let out_ms = first_varint(&timing, 3)?;
    let in_ms = first_varint(&timing, 4).unwrap_or(0);
    let fade_ms = first_varint(&timing, 5)?;
    let bpm = float(16).filter(|v| v.is_finite() && *v > 0.).unwrap_or(0.);
    Some(MixTransition {
        from,
        to,
        transition: Transition {
            bars: bars_for(fade_ms, bpm),
            start_ms: [Some(out_ms), Some(in_ms)],
            preset: None,
            ..Default::default()
        },
    })
}

/// The transition recipes from a playlist read through the `mix` lens.
fn parse_selected_mix(raw: &[u8]) -> Vec<MixTransition> {
    let mut out = Vec::new();
    let Ok(fields) = parse_fields(raw) else { return out };
    let Some(contents) = first_bytes(&fields, 5).and_then(|c| parse_fields(c).ok()) else { return out };
    for item in contents.iter().filter(|f| f.num == 3 && f.wire == 2) {
        let Some(item) = parse_fields(item.bytes).ok() else { continue };
        let Some(attributes) = first_bytes(&item, 2) else { continue };
        let Ok(attributes) = parse_fields(attributes) else { continue };
        for attr in attributes.iter().filter(|f| f.num == 11 && f.wire == 2) {
            let Some(attr) = parse_fields(attr.bytes).ok() else { continue };
            let key = first_bytes(&attr, 1).and_then(|b| std::str::from_utf8(b).ok());
            let value = first_bytes(&attr, 2).and_then(|b| std::str::from_utf8(b).ok());
            if let (Some("automix.auto_transition_recipe"), Some(value)) = (key, value) {
                if let Some(transition) = parse_transition_recipe(value) {
                    out.push(transition);
                    break;
                }
            }
        }
    }
    out
}

fn parse_mix_state(value: &[u8]) -> bool {
    parse_fields(value).ok().and_then(|f| first_varint(&f, 1)) == Some(1)
}

/// Ready-made transitions Spotify offers under these names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Fade,
    Rise,
    Blend,
    Wave,
    Melt,
    Slam,
    Dissolve,
    Surge,
    Afterglow,
    NoTransition,
}
impl Preset {
    pub const ALL: [Self; 10] = [
        Self::Fade, Self::Rise, Self::Blend, Self::Wave, Self::Melt,
        Self::Slam, Self::Dissolve, Self::Surge, Self::Afterglow, Self::NoTransition,
    ];
    /// The name Spotify shows for this transition.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fade => "Fade",
            Self::Rise => "Rise",
            Self::Blend => "Blend",
            Self::Wave => "Wave",
            Self::Melt => "Melt",
            Self::Slam => "Slam",
            Self::Dissolve => "Dissolve",
            Self::Surge => "Surge",
            Self::Afterglow => "Afterglow",
            Self::NoTransition => "No transition",
        }
    }
    /// The settings this preset starts from.
    pub fn transition(self) -> Transition {
        let mut t = Transition { preset: Some(self), ..Default::default() };
        match self {
            Self::Fade => { t.eq = EqBlend::None; }
            Self::Rise => { t.volume = VolumeBlend::Overlap; }
            Self::Blend => { t.volume = VolumeBlend::Overlap; t.eq = EqBlend::EqSwap; }
            Self::Wave => { t.volume = VolumeBlend::Overlap; t.filter = FilterBlend::LowPassIn; }
            Self::Melt => { t.volume = VolumeBlend::Overlap; t.filter = FilterBlend::HighPassIn; }
            Self::Slam => { t.volume = VolumeBlend::Cut; t.eq = EqBlend::None; }
            Self::Dissolve => { t.volume = VolumeBlend::FadeInFadeOut; t.eq = EqBlend::None; }
            Self::Surge => { t.volume = VolumeBlend::Overlap; t.filter = FilterBlend::HighPass; }
            Self::Afterglow => { t.eq = EqBlend::EqSwap; }
            Self::NoTransition => { t.volume = VolumeBlend::Cut; t.eq = EqBlend::None; }
        }
        t
    }
}
/// The new-effects palette Spotify unlocks after "Try out".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FxStyle {
    #[default]
    None,
    ReverbOutCentre,
    ReverbCutEnd,
    ReverbOutEnd,
    EchoHalfCutEnd,
    EchoHalfOutEnd,
    Echo3QCutEnd,
    Echo3QOutEnd,
    Echo1CutEnd,
    Echo1OutEnd,
    DelayHalfCutEnd,
    Delay3QCutEnd,
}
impl FxStyle {
    pub const ALL: [Self; 12] = [
        Self::None, Self::ReverbOutCentre, Self::ReverbCutEnd, Self::ReverbOutEnd,
        Self::EchoHalfCutEnd, Self::EchoHalfOutEnd, Self::Echo3QCutEnd, Self::Echo3QOutEnd,
        Self::Echo1CutEnd, Self::Echo1OutEnd, Self::DelayHalfCutEnd, Self::Delay3QCutEnd,
    ];
    /// The options shown in the Spotify control menu, in order.
    pub const MENU: [Self; 12] = [
        Self::ReverbOutCentre, Self::ReverbCutEnd, Self::ReverbOutEnd, Self::DelayHalfCutEnd,
        Self::Delay3QCutEnd, Self::EchoHalfCutEnd, Self::EchoHalfOutEnd, Self::Echo3QCutEnd,
        Self::Echo3QOutEnd, Self::Echo1CutEnd, Self::Echo1OutEnd, Self::None,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::ReverbOutCentre => "Reverb out center",
            Self::ReverbCutEnd => "Reverb cut end",
            Self::ReverbOutEnd => "Reverb out end",
            Self::EchoHalfCutEnd => "Echo ½ cut end",
            Self::EchoHalfOutEnd => "Echo ½ out end",
            Self::Echo3QCutEnd => "Echo ¾ cut end",
            Self::Echo3QOutEnd => "Echo ¾ out end",
            Self::Echo1CutEnd => "Echo 1 cut end",
            Self::Echo1OutEnd => "Echo 1 out end",
            Self::DelayHalfCutEnd => "Delay ½ cut end",
            Self::Delay3QCutEnd => "Delay ¾ cut end",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopStyle {
    #[default]
    None,
    OneBeat,
    TwoBeat,
    FourBeat,
    EightBeat,
    SixteenBeat,
    HalvingEnd,
}
impl LoopStyle {
    pub fn beats(self) -> u8 {
        match self {
            Self::None => 0,
            Self::OneBeat => 1,
            Self::TwoBeat => 2,
            Self::FourBeat | Self::HalvingEnd => 4,
            Self::EightBeat => 8,
            Self::SixteenBeat => 16,
        }
    }

    pub const ALL: [Self; 7] = [
        Self::None, Self::OneBeat, Self::TwoBeat, Self::FourBeat,
        Self::EightBeat, Self::SixteenBeat, Self::HalvingEnd,
    ];
    /// The options shown in the Spotify control menu, in order.
    pub const MENU: [Self; 7] = [
        Self::OneBeat, Self::TwoBeat, Self::FourBeat, Self::EightBeat,
        Self::SixteenBeat, Self::HalvingEnd, Self::None,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::OneBeat => "1 beat loop",
            Self::TwoBeat => "2 beat loop",
            Self::FourBeat => "4 beat loop",
            Self::EightBeat => "8 beat loop",
            Self::SixteenBeat => "16 beat loop",
            Self::HalvingEnd => "Loop halving",
        }
    }
}
/// Whether the incoming song is speed-matched to the outgoing one's beat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Beatmatch {
    /// Match when both songs have a usable beat grid.
    #[default]
    Auto,
    On,
    Off,
}
/// What the listener chose for a pair of songs. Without a choice [`plan`] decides.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transition {
    pub bars: u8,
    pub volume: VolumeBlend,
    pub eq: EqBlend,
    pub filter: FilterBlend,
    /// Beats that the way out of the first song and the way into the second are moved by.
    pub shift: [i16; 2],
    /// Explicit source positions for free dragging and millisecond nudges. Older
    /// saved transitions use the beat-relative shifts above.
    pub start_ms: [Option<u64>; 2],
    /// Hand-shaped curves for the outgoing and incoming lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_out_curve: Option<Curve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_in_curve: Option<Curve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_out_curve: Option<Curve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_in_curve: Option<Curve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_out_curve: Option<Curve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_in_curve: Option<Curve>,
    /// The named preset this came from, or `None` for a hand-tuned transition.
    #[serde(default)]
    pub preset: Option<Preset>,
    /// Extra effect, available after opting into the new effects.
    #[serde(default)]
    pub effect: FxStyle,
    /// Loop pointed at the end of the overlap, available after opting in.
    #[serde(default)]
    pub looping: LoopStyle,
    /// Whether the incoming song is sped up to match the outgoing one's beat.
    #[serde(default)]
    pub beatmatch: Beatmatch,
}
impl Default for Transition {
    fn default() -> Self {
        Self {
            bars: 8,
            volume: VolumeBlend::Smooth,
            eq: EqBlend::BassSwap,
            filter: FilterBlend::None,
            shift: [0; 2],
            start_ms: [None; 2],
            volume_out_curve: None,
            volume_in_curve: None,
            eq_out_curve: None,
            eq_in_curve: None,
            filter_out_curve: None,
            filter_in_curve: None,
            preset: None,
            effect: FxStyle::None,
            looping: LoopStyle::None,
            beatmatch: Beatmatch::Auto,
        }
    }
}
/// Ready-made transitions, in the order Spotify lists them.
pub const PRESETS: [Preset; 10] = Preset::ALL;

/// What [`plan`] knows about a song. Tempo is 0 and there is no grid when Spotify has none.
#[derive(Clone, Copy)]
pub struct Song<'a> {
    pub duration_ms: u64,
    pub bpm: f32,
    pub grid: Option<&'a Grid>,
}
impl Song<'_> {
    fn beat_ms(&self) -> f32 {
        if self.bpm > 0. { 60_000. / self.bpm } else { 500. }
    }
    fn beats(&self) -> &[(u32, bool)] {
        self.grid.map_or(&[], |g| &g.beats)
    }
    fn bars_ms(&self, count: u8) -> u64 {
        let mut bars = self.beats().iter().enumerate().filter(|(_, b)| b.1).map(|(i, _)| i);
        let per_bar = bars.next().zip(bars.next()).map_or(4, |(from, to)| to - from);
        (f32::from(count) * per_bar as f32 * self.beat_ms()) as u64
    }
    /// The last bar from which `length` still fits before the music ends, moved by `shift` beats.
    fn leaves(&self, length: u64, shift: i16) -> u64 {
        let beats = self.beats();
        let end = beats.last().map_or(self.duration_ms, |b| (b.0 as u64 + self.beat_ms() as u64).min(self.duration_ms));
        let latest = end.saturating_sub(length);
        let at = match beats.iter().rposition(|b| b.1 && b.0 as u64 <= latest) {
            Some(n) => beats[n.saturating_add_signed(shift as isize).min(beats.len() - 1)].0 as u64,
            None => latest.saturating_add_signed((shift as f32 * self.beat_ms()) as i64),
        };
        at.min(self.duration_ms.saturating_sub(length))
    }
    /// The first bar, moved by `shift` beats.
    fn enters(&self, shift: i16) -> u64 {
        let beats = self.beats();
        match beats.iter().position(|b| b.1) {
            Some(n) => beats[n.saturating_add_signed(shift as isize).min(beats.len() - 1)].0 as u64,
            None => (shift.max(0) as f32 * self.beat_ms()) as u64,
        }
    }
}
/// How fast the second song has to play for its beats to fall on those of the first. Twice or half
/// the tempo falls on them too. `None` when they are too far apart to hide it.
fn matched(a: f32, b: f32) -> Option<f32> {
    let ratio = if a > 0. && b > 0. { a / b } else { return None };
    [1., 2., 0.5].into_iter().map(|k| ratio * k).find(|r| (0.92..=1.08).contains(r))
}
/// Whether the two songs have beat grids and a tempo ratio that can be matched.
pub fn beatmatchable(a: &Song, b: &Song) -> Option<f32> {
    matched(a.bpm, b.bpm).filter(|_| !a.beats().is_empty() && !b.beats().is_empty())
}

fn limit_ms(a: &Song, b: &Song) -> u64 {
    (a.duration_ms.min(b.duration_ms) / 5).min(35_000)
}

/// Whole bars that can be used without truncating the overlap.
pub fn bar_options(a: &Song, b: &Song) -> impl Iterator<Item = u8> {
    let limit = limit_ms(a, b);
    let durations = [2, 4, 8, 16].map(|n| (n, a.bars_ms(n)));
    durations.into_iter().filter_map(move |(n, length)| (250..=limit).contains(&length).then_some(n))
}
/// Two analyzed songs can swap bass even when their tempos are too far apart to sync.
fn auto(grids: bool) -> Transition {
    Transition {
        bars: if grids { 8 } else { 4 },
        eq: if grids { EqBlend::BassSwap } else { EqBlend::None },
        ..Default::default()
    }
}
/// Where and how `a` goes over into `b`. `None` when one of them is too short for it.
pub fn plan(a: &Song, b: &Song, chosen: Option<&Transition>) -> Option<Blend> {
    if chosen.is_some_and(|t| t.preset == Some(Preset::NoTransition)) {
        return None;
    }
    // The same tempo is no use without knowing where the beats are.
    let possible = beatmatchable(a, b);
    let beaten = chosen.map_or(true, |t| !matches!(t.beatmatch, Beatmatch::Off));
    let speed = possible.filter(|_| beaten);
    let t = chosen.copied().unwrap_or_else(|| auto(!a.beats().is_empty() && !b.beats().is_empty()));
    let bars = if speed.is_some() {
        bar_options(a, b).filter(|&n| n <= t.bars).last().unwrap_or(0)
    } else {
        0
    };
    // Keep the chosen bars for re-enabling beatmatching, independently of the free fade.
    let count = if bars > 0 { bars } else if !beaten { 4 } else { t.bars };
    let length_ms = a.bars_ms(count).min(limit_ms(a, b));
    let beat_ms = a.beat_ms();
    let (echo_ms, echo_cut) = match t.effect {
        FxStyle::EchoHalfCutEnd | FxStyle::DelayHalfCutEnd => ((beat_ms * 0.5) as u32, true),
        FxStyle::EchoHalfOutEnd => ((beat_ms * 0.5) as u32, false),
        FxStyle::Echo3QCutEnd | FxStyle::Delay3QCutEnd => ((beat_ms * 0.75) as u32, true),
        FxStyle::Echo3QOutEnd => ((beat_ms * 0.75) as u32, false),
        FxStyle::Echo1CutEnd => (beat_ms as u32, true),
        FxStyle::Echo1OutEnd => (beat_ms as u32, false),
        _ => (0, false),
    };
    let (reverb_amount, reverb_cut, reverb_centre) = match t.effect {
        FxStyle::ReverbOutCentre => (0.34, false, true),
        FxStyle::ReverbCutEnd => (0.34, true, false),
        FxStyle::ReverbOutEnd => (0.34, false, false),
        _ => (0., false, false),
    };
    let echo_amount = if echo_ms > 0 { 0.42 } else { 0. };
    let echo_feedback = if matches!(t.effect, FxStyle::DelayHalfCutEnd | FxStyle::Delay3QCutEnd) || echo_ms == 0 { 0. } else { 0.38 };
    let speed = speed.filter(|_| bars > 0).unwrap_or(1.);
    let heard = (length_ms as f64 * speed as f64).ceil() as u64;
    (length_ms >= 250).then(|| Blend {
        leave_ms: t.start_ms[0].unwrap_or_else(|| a.leaves(length_ms, t.shift[0])).min(a.duration_ms - length_ms),
        enter_ms: t.start_ms[1].unwrap_or_else(|| b.enters(t.shift[1])).min(b.duration_ms.saturating_sub(heard)),
        length_ms,
        bars,
        speed,
        volume: t.volume,
        eq: t.eq,
        filter: t.filter,
        loop_ms: (beat_ms * f32::from(t.looping.beats())).round() as u32,
        halve_loop: t.looping == LoopStyle::HalvingEnd,
        volume_out: t.volume_out_curve.unwrap_or_default(),
        volume_in: t.volume_in_curve.unwrap_or_default(),
        eq_out: t.eq_out_curve.unwrap_or_default(),
        eq_in: t.eq_in_curve.unwrap_or_default(),
        filter_out: t.filter_out_curve.unwrap_or_default(),
        filter_in: t.filter_in_curve.unwrap_or_default(),
        echo_ms,
        echo_amount,
        echo_feedback,
        echo_cut,
        reverb_amount,
        reverb_cut,
        reverb_centre,
    })
}

impl SpClient {
    /// Spotify's Mix of a playlist: whether it is mixed there and the custom transitions.
    pub async fn playlist_mix(&self, playlist_uri: &str) -> Result<PlaylistMix, SpotifyError> {
        let raw = self.playlist_v2_mix(playlist_uri).await?;
        let transitions = parse_selected_mix(&raw);
        let mixed = match self.extended_metadata(&[playlist_uri], MIX_STATE).await {
            Ok(state) => entries(&state).ok().is_some_and(|all| all.iter().any(|(_, value)| parse_mix_state(value))),
            Err(_) => false,
        };
        Ok(PlaylistMix { mixed, transitions })
    }
    /// Beats and waveform of one track. Either may be missing.
    pub async fn grid(&self, uri: &str) -> Result<Grid, SpotifyError> {
        let (uris, mut grid) = ([uri], Grid::default());
        let (beats, wave) = tokio::join!(self.extended_metadata(&uris, BEATS), self.extended_metadata(&uris, WAVEFORM));
        if let Some((_, value)) = entries(&beats?)?.first() {
            grid.beats = parse_beats(value).unwrap_or_default()
        }
        if let Some((_, value)) = wave.as_deref().ok().and_then(|raw| entries(raw).ok()).unwrap_or_default().first() {
            grid.wave = parse_wave(value).unwrap_or_default()
        }
        Ok(grid)
    }
    /// Tempo and key of up to [`TEMPO_BATCH`] tracks by URI. Those Spotify has not analyzed are left out.
    pub async fn tempos(&self, uris: &[String]) -> Result<HashMap<String, Tempo>, SpotifyError> {
        let raw = self.extended_metadata(uris, AUDIO_ATTRIBUTES).await?;
        Ok(entries(&raw)?.into_iter().filter_map(|(uri, value)| Some((uri, parse_tempo(value)?))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{field_bytes, field_string, field_varint};

    fn attributes(bpm: f64, camelot: Option<(&str, &str)>) -> Vec<u8> {
        let mut out = vec![1 << 3 | 1];
        out.extend(bpm.to_le_bytes());
        if let Some((value, color)) = camelot {
            let (mut wheel, mut key) = (Vec::new(), Vec::new());
            field_string(&mut wheel, 1, value);
            field_string(&mut wheel, 2, color);
            field_string(&mut key, 1, "D#");
            field_varint(&mut key, 2, 1);
            field_bytes(&mut key, 3, &wheel);
            field_bytes(&mut out, 2, &key);
        }
        out
    }

    /// A song with a bar of four beats, beginning at `from`.
    fn grid(bpm: f32, from: u32, beats: usize) -> Grid {
        Grid { beats: (0..beats).map(|n| (from + (n as f32 * 60_000. / bpm) as u32, n % 4 == 0)).collect(), wave: Vec::new() }
    }
    fn song(bpm: f32, grid: Option<&Grid>) -> Song<'_> {
        Song { duration_ms: 180_000, bpm, grid }
    }

    fn blend_kind(b: &Blend) -> (f32, EqBlend) {
        (b.speed, b.eq)
    }

    #[test]
    fn playlist_mix_reads_spotify_transitions() {
        use base64::Engine as _;
        let mut timing = Vec::new();
        field_varint(&mut timing, 3, 150_000);
        field_varint(&mut timing, 4, 250);
        field_varint(&mut timing, 5, 12_000);
        field_string(&mut timing, 10, "spotify:track:a");
        field_string(&mut timing, 11, "spotify:track:b");
        crate::proto::write_varint(&mut timing, (16 << 3) | 5);
        timing.extend(120f32.to_le_bytes());
        let mut preset = Vec::new();
        field_varint(&mut preset, 1, 3);
        let mut recipe = Vec::new();
        field_bytes(&mut recipe, 1, &timing);
        field_bytes(&mut recipe, 2, &preset);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&recipe);
        assert!(parse_transition_recipe(&encoded).is_some(), "recipe");
        let mut attr = Vec::new();
        field_string(&mut attr, 1, "automix.auto_transition_recipe");
        field_string(&mut attr, 2, &encoded);
        let mut attributes = Vec::new();
        field_bytes(&mut attributes, 11, &attr);
        let mut item = Vec::new();
        field_string(&mut item, 1, "spotify:track:a");
        field_bytes(&mut item, 2, &attributes);
        let mut contents = Vec::new();
        field_bytes(&mut contents, 3, &item);
        let mut selected = Vec::new();
        field_bytes(&mut selected, 5, &contents);
        let found = parse_selected_mix(&selected);
        assert_eq!(found.len(), 1);
        let t = &found[0];
        assert_eq!((t.from.as_str(), t.to.as_str()), ("spotify:track:a", "spotify:track:b"));
        assert_eq!(t.transition.bars, 6);
        assert_eq!(t.transition.start_ms, [Some(150_000), Some(250)]);
        assert_eq!(t.transition.preset, None);
        assert!(parse_mix_state(&[0x08, 0x01]));
        assert!(!parse_mix_state(&[]));
    }

    #[test]
    fn beats_and_waveforms_are_read_from_the_wire() {
        let mut raw = Vec::new();
        field_varint(&mut raw, 1, 3);
        for n in 0..12u32 {
            let mut beat = Vec::new();
            if n > 0 {
                beat.push(1 << 3 | 5);
                beat.extend((n as f32 * 0.5).to_le_bytes());
            }
            field_varint(&mut beat, 3, (n % 3 + 1) as u64);
            field_bytes(&mut raw, 2, &beat);
        }
        let beats = parse_beats(&raw).unwrap();
        assert_eq!((beats[0], beats[1], beats[3]), ((0, true), (500, false), (1500, true)));
        let mut raw = Vec::new();
        field_bytes(&mut raw, 3, &[0, 200, 1, 50]);
        field_bytes(&mut raw, 4, &[20, 40, 0]);
        field_bytes(&mut raw, 5, &[50, 100]);
        assert_eq!(parse_wave(&raw).unwrap(), [[0, 146, 73], [255, 255, 255], [119, 0, 0]]);
        let mut silent = Vec::new();
        field_bytes(&mut silent, 3, &[0, 0, 0]);
        assert!(parse_wave(&silent).is_none());
        assert!(parse_wave(&[]).is_none() && parse_beats(&[]).is_none());
    }

    #[test]
    fn songs_meet_on_the_first_beat_of_a_bar() {
        let (a, b) = (grid(120., 250, 340), grid(124., 700, 300));
        let blend = plan(&song(120., Some(&a)), &song(124., Some(&b)), None).unwrap();
        assert_eq!((blend.length_ms, blend.enter_ms), (16_000, 700));
        assert!(a.beats.contains(&(blend.leave_ms as u32, true)), "{} is no first beat", blend.leave_ms);
        let end = a.beats.last().unwrap().0 as u64 + 500;
        assert!(blend.leave_ms + blend.length_ms <= end && blend.leave_ms + blend.length_ms + 2_000 > end, "as late as it fits");
        assert!((blend.speed - 120. / 124.).abs() < 1e-3);
        let moved = Transition { shift: [-4, 8], ..Default::default() };
        let moved = plan(&song(120., Some(&a)), &song(124., Some(&b)), Some(&moved)).unwrap();
        assert_eq!((blend.leave_ms - moved.leave_ms, moved.enter_ms), (2_000, b.beats[8].0 as u64));
    }

    #[test]
    fn free_time_keeps_the_chosen_bars_and_exact_positions() {
        let (a, b) = (grid(120., 0, 360), grid(122., 0, 366));
        let (a, b) = (song(120., Some(&a)), song(122., Some(&b)));
        let mut t = Transition { bars: 8, start_ms: [Some(140_010), Some(90)], ..Default::default() };
        let sync = plan(&a, &b, Some(&t)).unwrap();
        assert_eq!((sync.bars, sync.length_ms, sync.leave_ms, sync.enter_ms), (8, 16_000, 140_010, 90));
        t.beatmatch = Beatmatch::Off;
        let free = plan(&a, &b, Some(&t)).unwrap();
        assert_eq!((free.speed, free.bars, free.length_ms), (1., 0, 8000));
        t.beatmatch = Beatmatch::On;
        assert_eq!(plan(&a, &b, Some(&t)), Some(sync));
        assert_eq!(bar_options(&a, &Song { duration_ms: 60_000, ..b }).collect::<Vec<_>>(), [2, 4]);
        let legacy: Transition = serde_json::from_str(r#"{"shift":[-1,2]}"#).unwrap();
        assert_eq!(legacy.start_ms, [None; 2]);
        assert_eq!(plan(&a, &b, Some(&legacy)).unwrap().enter_ms, 983);
        let far = plan(&a, &Song { bpm: 150., ..b }, None).unwrap();
        assert_eq!((far.speed, far.eq, far.bars, far.length_ms), (1., EqBlend::BassSwap, 0, 16_000));
    }

    #[test]
    fn looping_and_delay_follow_the_outgoing_tempo() {
        let a = song(120., None);
        let mut t = Transition { looping: LoopStyle::TwoBeat, effect: FxStyle::Delay3QCutEnd, ..Default::default() };
        let delay = plan(&a, &a, Some(&t)).unwrap();
        assert_eq!((delay.loop_ms, delay.echo_ms, delay.echo_feedback), (1000, 375, 0.));
        t.looping = LoopStyle::HalvingEnd;
        t.effect = FxStyle::EchoHalfOutEnd;
        let echo = plan(&a, &a, Some(&t)).unwrap();
        assert!(echo.halve_loop && echo.echo_feedback > 0. && !echo.echo_cut);
        assert_eq!(echo.echo_ms, 250);
        assert_eq!(plan(&a, &a, Some(&Preset::NoTransition.transition())), None);
    }

    #[test]
    fn tempo_is_matched_only_where_it_can_be_hidden() {
        assert!((matched(139., 135.).unwrap() - 1.0296).abs() < 1e-3);
        assert!((matched(140., 70.).unwrap() - 1.).abs() < 1e-3, "every other beat falls on one");
        assert_eq!(matched(90., 128.), None);
        assert_eq!(matched(0., 128.), None);
        let blind = plan(&song(120., None), &song(122., None), None).unwrap();
        assert_eq!((blend_kind(&blind), blind.length_ms), ((1., EqBlend::None), 8_000), "without beats it is a short fade");
        let far = plan(&song(90., None), &song(128., None), None).unwrap();
        assert_eq!((far.speed, far.eq, far.enter_ms), (1., EqBlend::None, 0));
        assert_eq!(far.leave_ms + far.length_ms, 180_000);
    }

    #[test]
    fn short_songs_and_wild_shifts_stay_inside_the_song() {
        let short = Song { duration_ms: 600, bpm: 120., grid: None };
        assert_eq!(plan(&short, &song(120., None), None), None);
        let g = grid(120., 0, 340);
        for shift in [[-30_000, -30_000], [30_000, 30_000]] {
            for grid in [None, Some(&g)] {
                let t = Transition { shift, bars: 16, ..Default::default() };
                let blend = plan(&song(120., grid), &song(120., grid), Some(&t)).unwrap();
                assert!(blend.leave_ms + blend.length_ms <= 180_000, "{shift:?}: {blend:?}");
            }
        }
    }

    #[test]
    fn tempo_and_key_are_read_per_track() {
        let mut array = Vec::new();
        field_varint(&mut array, 2, AUDIO_ATTRIBUTES);
        for (uri, value) in [("spotify:track:a", attributes(138.7, Some(("2A", "#5CEFA2")))), ("spotify:track:b", attributes(90., None)), ("spotify:track:c", attributes(0., None))] {
            let (mut any, mut data) = (Vec::new(), Vec::new());
            field_string(&mut any, 1, "type.googleapis.com/x");
            field_bytes(&mut any, 2, &value);
            field_string(&mut data, 2, uri);
            field_bytes(&mut data, 3, &any);
            field_bytes(&mut array, 3, &data);
        }
        let mut raw = Vec::new();
        field_bytes(&mut raw, 2, &array);
        let all: HashMap<_, _> = entries(&raw).unwrap().into_iter().filter_map(|(u, v)| Some((u, parse_tempo(v)?))).collect();
        assert_eq!(all["spotify:track:a"], Tempo { bpm: 138.7, key: "2A".into(), color: Some(0x5cefa2) });
        assert_eq!(all["spotify:track:b"], Tempo { bpm: 90., ..Default::default() });
        assert!(!all.contains_key("spotify:track:c"), "0 BPM means that it is not known");
    }
}
