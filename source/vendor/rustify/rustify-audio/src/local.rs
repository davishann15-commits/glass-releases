//! Local audio file decoding/probing (MP3, AAC/M4A, FLAC, Ogg Vorbis, WAV)
//! using Symphonia. Used for local-files playback and scanning.

use crate::growing::{GrowingAudio, GrowingReader};
use crate::ogg::DecodedAudio;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::errors::{decode_error, Error as SymError, SeekErrorKind};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes};
use symphonia::core::meta::{Limit, MetadataOptions, MetadataRevision, StandardTagKey, StandardVisualKey, Value};
use symphonia::core::probe::{Descriptor, Hint, Instantiate, Probe, QueryDescriptor};
use symphonia::default::formats::IsoMp4Reader;

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Symphonia panics on some damaged files. One of them must not stop a scan or the player.
fn guarded<T>(read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(read)).unwrap_or_else(|_| Err("damaged audio file".into()))
}

fn formats() -> &'static Probe {
    static PROBE: OnceLock<Probe> = OnceLock::new();
    PROBE.get_or_init(|| {
        let mut probe = Probe::default();
        // The first match wins, so this one replaces the default MP4 reader.
        for format in IsoMp4Reader::query() {
            probe.register(&Descriptor { inst: Instantiate::Format(open_mp4), ..*format });
        }
        symphonia::default::register_enabled_formats(&mut probe);
        probe
    })
}

/// Symphonia 0.5 believes an MP4 that claims billions of table entries. It reserves up to 64 GB for
/// them, which ends the process, or counts through them for many seconds.
fn open_mp4(
    mut source: MediaSourceStream,
    options: &FormatOptions,
) -> symphonia::core::errors::Result<Box<dyn FormatReader>> {
    // The probe stops at "ftyp", which comes after the size of the atom.
    let (Some(start), Some(len)) = (source.pos().checked_sub(4), source.byte_len()) else {
        return decode_error("mp4: no start");
    };
    if !mp4_tables_fit(&mut source, start..len, len, 0)? {
        return decode_error("mp4: table is longer than the file");
    }
    source.seek(SeekFrom::Start(start))?;
    source.read_exact(&mut [0; 4])?;
    Ok(Box::new(IsoMp4Reader::try_new(source, options)?))
}

fn mp4_tables_fit(
    source: &mut MediaSourceStream,
    atoms: std::ops::Range<u64>,
    len: u64,
    depth: u8,
) -> std::io::Result<bool> {
    let mut at = atoms.start;
    // Symphonia also reads a header of which only the beginning is inside.
    while at < atoms.end && at + 8 <= len {
        source.seek(SeekFrom::Start(at))?;
        let mut size = source.read_be_u32()? as u64;
        let kind = source.read_quad_bytes()?;
        let mut data = at + 8;
        if size == 1 {
            size = source.read_be_u64()?;
            data += 8;
        }
        let end = if size == 0 { atoms.end } else { at.saturating_add(size) };
        // Only the outer level may be cut off, as in an unfinished download.
        if end < data || end > atoms.end && depth > 0 {
            return Ok(false);
        }
        let entry = match &kind {
            // The samples of a fragment take at least a byte each.
            b"trun" => 1,
            b"stco" | b"stsz" => 4,
            b"stts" | b"co64" => 8,
            b"stsc" => 12,
            _ => 0,
        };
        if entry > 0 {
            source.read_be_u32()?;
            let same_size = &kind == b"stsz" && source.read_be_u32()? != 0;
            if !same_size && source.read_be_u32()? as u64 * entry > len - data {
                return Ok(false);
            }
        } else if depth < 5
            && matches!(&kind, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"moof" | b"traf")
            && !mp4_tables_fit(source, data..end.min(len), len, depth + 1)?
        {
            return Ok(false);
        }
        // The tags are in "udta", or in a "meta" of their own.
        let tags = match (&kind, depth) {
            (b"udta", 1) => !mp4_tags_fit(source, data..end, len, 0)?,
            (b"meta", 0) => !mp4_tags_fit(source, at..end, len, 0)?,
            _ => false,
        };
        if tags {
            return Ok(false);
        }
        at = end;
    }
    Ok(true)
}

/// The same for the atoms around a tag: "meta", "ilst", one for each tag, and at last its text or
/// picture, for which Symphonia reserves what it claims. Other atoms are skipped, whatever they say.
fn mp4_tags_fit(
    source: &mut MediaSourceStream,
    atoms: std::ops::Range<u64>,
    len: u64,
    level: u8,
) -> std::io::Result<bool> {
    let mut at = atoms.start;
    while at < atoms.end && at + 8 <= len {
        source.seek(SeekFrom::Start(at))?;
        let mut size = source.read_be_u32()? as u64;
        let kind = source.read_quad_bytes()?;
        let mut data = at + 8;
        if size == 1 {
            size = source.read_be_u64()?;
            data += 8;
        }
        if &kind == b"meta" && level == 0 {
            // Its version. Without one Symphonia counts below zero.
            data += 4;
        }
        let end = at.saturating_add(size);
        let read = match level {
            0 => &kind == b"meta",
            1 => &kind == b"ilst",
            2 => false,
            _ => matches!(&kind, b"data" | b"mean" | b"name"),
        };
        if size == 0 && level == 1 {
            // A list without tags.
            break;
        }
        if read && (end < data || end > atoms.end.min(len)) {
            return Ok(false);
        }
        if end < data {
            break;
        }
        if (read && level < 2 || level == 2) && !mp4_tags_fit(source, data..end, len, level + 1)? {
            return Ok(false);
        }
        at = end;
    }
    Ok(true)
}

pub fn decode_file(path: &Path) -> Result<DecodedAudio, String> {
    StreamDecoder::file(path)?.decode_all()
}

/// Decodes an in-memory audio file. `ext` is a format hint such as `mp3`,
/// `m4a`, `flac`, `ogg`, `wav`.
pub fn decode_file_bytes(data: Vec<u8>, ext: &str) -> Result<DecodedAudio, String> {
    StreamDecoder::open(Box::new(Cursor::new(data)), ext)?.decode_all()
}

struct AudioBytes(Arc<Vec<u8>>, std::ops::Range<usize>);

impl AsRef<[u8]> for AudioBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0[self.1.clone()]
    }
}

/// The furthest a song can be moved into another key, in semitones.
pub const MAX_SHIFT: f32 = 12.;
/// How much slower or faster than it was recorded a song can be played.
pub const SONG_PACE: std::ops::RangeInclusive<f32> = 0.5..=1.5;

pub(crate) fn song_pace(pace: f32) -> f32 {
    if pace.is_finite() { pace.clamp(*SONG_PACE.start(), *SONG_PACE.end()) } else { 1. }
}

/// Keeps only the current decoded packet. The first is decoded synchronously
/// so the output starts with a known rate, channel count and valid audio.
pub struct StreamDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    start_ts: u64,
    packet_ts: u64,
    time_base: Option<symphonia::core::units::TimeBase>,
    packet: Option<SampleBuffer<f32>>,
    skip: usize,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    pub(crate) duration_ms: u64,
    /// The download being played, and whether the open reader can seek in it.
    growing: Option<(Arc<GrowingAudio>, bool)>,
    /// How many semitones higher it is played.
    pub(crate) shift: f32,
    /// How many times as fast it is played.
    pub(crate) pace: f32,
    /// Whether the pitch moves with the pace, like a record.
    pub(crate) vinyl: bool,
    /// What its samples are multiplied by.
    pub(crate) gain: f32,
}

impl StreamDecoder {
    /// Plays in another key, as fast as before.
    pub fn transposed(mut self, semitones: f32) -> Self {
        self.shift = if semitones.is_finite() { semitones.clamp(-MAX_SHIFT, MAX_SHIFT) } else { 0. };
        self
    }

    /// Plays at another tempo, in the same key unless `vinyl` is on.
    pub fn paced(mut self, pace: f32) -> Self {
        self.pace = song_pace(pace);
        self
    }

    /// Lets the pitch move with the pace, as on a record.
    pub fn vinyl(mut self, vinyl: bool) -> Self {
        self.vinyl = vinyl;
        self
    }

    /// Plays louder or quieter than it was made, whatever the volume is.
    pub fn levelled(mut self, gain: f32) -> Self {
        self.gain = if gain.is_finite() { gain.clamp(0., 8.) } else { 1. };
        self
    }

    pub fn file(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        Self::open(Box::new(file), &extension_of(path))
    }

    pub fn cached(file: File) -> Result<Self, String> {
        Self::container(Box::new(file))
    }

    /// Plays a download from its start while the rest is still arriving.
    /// Blocks until the first packet can be decoded.
    pub fn growing(audio: Arc<GrowingAudio>) -> Result<Self, String> {
        let source = GrowingReader::new(&audio);
        let seekable = source.is_seekable();
        let mut stream = Self::container(Box::new(source))?;
        stream.growing = Some((audio, seekable));
        Ok(stream)
    }

    fn container(source: Box<dyn MediaSource>) -> Result<Self, String> {
        let mut source = MediaSourceStream::new(source, Default::default());
        let mut header = [0; 27];
        source.read_exact(&mut header).map_err(|e| e.to_string())?;
        if header.starts_with(b"fLaC") {
            source.rewind().map_err(|e| e.to_string())?;
            return Self::probe(source, "flac");
        }
        // Skip any leading Ogg metadata pages without reading the whole episode.
        let mut offset = 0;
        while header.starts_with(b"OggS") {
            let mut lacing = [0u8; 255];
            let segments = &mut lacing[..header[26] as usize];
            source.read_exact(segments).map_err(|e| e.to_string())?;
            let body = segments.iter().map(|&n| n as u64).sum::<u64>();
            let mut magic = [0; 7];
            if body >= 7 {
                source.read_exact(&mut magic).map_err(|e| e.to_string())?;
                if &magic == b"\x01vorbis" {
                    source
                        .seek(SeekFrom::Start(offset))
                        .map_err(|e| e.to_string())?;
                    return Self::probe(source, "ogg");
                }
            }
            offset += 27 + segments.len() as u64 + body;
            source
                .seek(SeekFrom::Start(offset))
                .map_err(|e| e.to_string())?;
            source.read_exact(&mut header).map_err(|e| e.to_string())?;
        }
        Err("unrecognized cached audio".into())
    }

    pub fn audio(data: Arc<Vec<u8>>) -> Result<Self, String> {
        let (range, ext) = if data.starts_with(b"fLaC") {
            (0..data.len(), "flac")
        } else {
            let (start, end) = crate::ogg::ogg_stream_bounds(&data)?;
            (start..end, "ogg")
        };
        Self::open(Box::new(Cursor::new(AudioBytes(data, range))), ext)
    }

    /// A whole file in memory. `ext` is a hint, as for [`decode_file_bytes`].
    pub fn bytes(data: Arc<Vec<u8>>, ext: &str) -> Result<Self, String> {
        let all = 0..data.len();
        Self::open(Box::new(Cursor::new(AudioBytes(data, all))), ext)
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// 0 when the file does not say.
    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub(crate) fn open(source: Box<dyn MediaSource>, ext: &str) -> Result<Self, String> {
        Self::probe(MediaSourceStream::new(source, Default::default()), ext)
    }

    fn probe(mss: MediaSourceStream, ext: &str) -> Result<Self, String> {
        guarded(|| Self::probe_format(mss, ext))
    }

    fn probe_format(mss: MediaSourceStream, ext: &str) -> Result<Self, String> {
        let mut hint = Hint::new();
        if !ext.is_empty() {
            hint.with_extension(ext);
        }
        let format_opts = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let probed = formats()
            .format(&hint, mss, &format_opts, &MetadataOptions::default())
            .map_err(|e| format!("probe: {e}"))?;
        let format = probed.format;
        let track = format
            .default_track()
            .ok_or_else(|| "no audio track in file".to_string())?;
        let track_id = track.id;
        let codec_params = track.codec_params.clone();
        let decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| format!("codec: {e}"))?;
        let mut stream = Self {
            format,
            decoder,
            track: track_id,
            start_ts: codec_params.start_ts,
            packet_ts: 0,
            time_base: codec_params.time_base,
            packet: None,
            skip: 0,
            rate: 0,
            channels: 0,
            duration_ms: 0,
            growing: None,
            shift: 0.,
            pace: 1.,
            vinyl: false,
            gain: 1.,
        };
        if !stream.advance()? {
            return Err("decoded zero audio samples".into());
        }
        stream.duration_ms =
            codec_params.n_frames.unwrap_or(0).saturating_mul(1000) / stream.rate as u64;
        Ok(stream)
    }

    pub(crate) fn samples(&self) -> &[f32] {
        self.packet
            .as_ref()
            .map_or(&[], |buf| &buf.samples()[self.skip..])
    }

    pub(crate) fn seek(&mut self, frame: u64) -> Result<bool, String> {
        guarded(|| self.seek_frame(frame))
    }

    fn seek_frame(&mut self, frame: u64) -> Result<bool, String> {
        // Let codecs with overlap (Vorbis, MP3) rebuild their history before
        // the requested frame. Discard the preroll, including the packet prefix.
        let start = frame.saturating_sub(self.rate as u64 / 10);
        let (num, den) = self.time_base.map_or((1, 1), |tb| {
            (tb.numer as u64 * self.rate as u64, tb.denom as u64)
        });
        let ts = self.start_ts + start.saturating_mul(den) / num;
        // A reader opened during the download only moves forward. Start over:
        // with a seekable one if everything has arrived by now, otherwise skip
        // ahead from the start as the bytes come in.
        if let Some((audio, false)) = &self.growing {
            let (rate, channels, duration_ms) = (self.rate, self.channels, self.duration_ms);
            let next = Self::growing(audio.clone())?;
            if (next.rate, next.channels) != (rate, channels) {
                return Err("invalid or changing audio format".into());
            }
            *self = next;
            self.duration_ms = self.duration_ms.max(duration_ms);
            // The first packet is already decoded and out of the reader's
            // reach, so positions close to it are found by decoding on.
            if start < self.rate as u64 {
                while !self.skip_to(frame, num, den) {
                    if !self.advance()? {
                        return Ok(false);
                    }
                }
                return Ok(true);
            }
        }
        match self.format.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts,
                track_id: self.track,
            },
        ) {
            Ok(_) => {}
            // Past the last sample: the track is over, not broken.
            Err(SymError::SeekError(SeekErrorKind::OutOfRange)) => return Ok(false),
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(false)
            }
            Err(e) => return Err(format!("seek: {e}")),
        }
        self.decoder.reset();
        while self.advance()? {
            if self.skip_to(frame, num, den) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Drops the samples before `frame` from the current packet. False if the
    /// packet ends before it.
    fn skip_to(&mut self, frame: u64, num: u64, den: u64) -> bool {
        // A preroll packet can decode to zero frames (notably Vorbis).
        let packet_frame = self
            .packet_ts
            .saturating_sub(self.start_ts)
            .saturating_mul(num)
            / den;
        let skip = frame.saturating_sub(packet_frame);
        let count = (self.samples().len() / self.channels) as u64;
        if skip < count {
            self.skip = skip as usize * self.channels;
        }
        skip < count
    }

    pub(crate) fn advance(&mut self) -> Result<bool, String> {
        guarded(|| self.next_packet())
    }

    fn next_packet(&mut self) -> Result<bool, String> {
        self.skip = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(false)
                }
                Err(SymError::ResetRequired) => return Ok(false),
                Err(e) => return Err(format!("packet: {e}")),
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    let channels = spec.channels.count();
                    if spec.rate == 0
                        || channels == 0
                        || (self.rate != 0 && (spec.rate != self.rate || channels != self.channels))
                    {
                        return Err("invalid or changing audio format".into());
                    }
                    self.rate = spec.rate;
                    self.channels = channels;
                    if decoded.frames() == 0 {
                        continue;
                    }
                    if self
                        .packet
                        .as_ref()
                        .is_none_or(|b| b.capacity() < decoded.frames() * channels)
                    {
                        self.packet = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
                    }
                    let buf = self.packet.as_mut().unwrap();
                    buf.copy_interleaved_ref(decoded);
                    self.packet_ts = packet.ts();
                    return Ok(true);
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(false)
                }
                Err(e) => return Err(format!("decode: {e}")),
            }
        }
    }

    fn decode_all(mut self) -> Result<DecodedAudio, String> {
        let mut samples = self.samples().to_vec();
        while self.advance()? {
            samples.extend_from_slice(self.samples());
        }
        Ok(DecodedAudio {
            sample_rate: self.rate,
            channels: self.channels as u16,
            samples,
        })
    }
}

/// What a file says about itself. Empty where it says nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
}

/// Whether the player can open the file and decode its beginning.
pub fn playable(path: &Path) -> bool {
    StreamDecoder::file(path).is_ok()
}

/// Cheaply probes a local audio file for its text tags and duration, which is 0 when unknown.
pub fn probe_info(path: &Path) -> Option<AudioInfo> {
    guarded(|| {
        let file = File::open(path).map_err(|e| e.to_string())?;
        probe_source(Box::new(file), &extension_of(path)).ok_or_else(|| "no info".into())
    })
    .ok()
}

fn probe_source(source: Box<dyn MediaSource>, ext: &str) -> Option<AudioInfo> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(ext);
    }
    let mut probed = formats()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let mut info = AudioInfo::default();
    // The tags of the container come first, then those in front of it, as ID3 is.
    if let Some(rev) = probed.format.metadata().skip_to_latest() {
        info.fill(rev);
    }
    if let Some(rev) = probed.metadata.get().as_mut().and_then(|m| m.skip_to_latest()) {
        info.fill(rev);
    }
    crate::text::repair(&mut [&mut info.title, &mut info.artist, &mut info.album]);
    if let Some(cp) = probed.format.default_track().map(|t| &t.codec_params) {
        let rate = cp.sample_rate.unwrap_or(0) as u64;
        info.duration_ms = cp.n_frames.unwrap_or(0).saturating_mul(1000).checked_div(rate).unwrap_or(0);
    }
    Some(info)
}

impl AudioInfo {
    /// Takes what is still missing.
    fn fill(&mut self, rev: &MetadataRevision) {
        let text = |key: StandardTagKey| {
            let mut all: Vec<String> = Vec::new();
            for tag in rev.tags().iter().filter(|t| t.std_key == Some(key)) {
                let Value::String(value) = &tag.value else { continue };
                let value: String = value.chars().filter(|c| !c.is_control()).take(512).collect();
                let value = value.trim();
                if !value.is_empty() && !all.iter().any(|x| x == value) {
                    all.push(value.to_owned())
                }
            }
            all.join(", ")
        };
        for (field, keys) in [
            (&mut self.title, &[StandardTagKey::TrackTitle][..]),
            (&mut self.artist, &[StandardTagKey::Artist, StandardTagKey::AlbumArtist]),
            (&mut self.album, &[StandardTagKey::Album]),
        ] {
            for &key in keys {
                if field.is_empty() {
                    *field = text(key)
                }
            }
        }
    }
}

fn embedded_cover_path_allowed(path: &Path) -> bool {
    use std::path::Component;
    let Some(text) = path.to_str() else { return false };
    if !path.is_absolute()
        || text.len() > 32_768
        || text.starts_with("//")
        || text.starts_with("\\\\")
        || text.contains(['\0', '\n', '\r'])
        || path.components().any(|part| part == Component::ParentDir)
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
            && !text.as_bytes().get(2..).is_some_and(|rest| rest.contains(&b':'))
    }
    // Elsewhere a colon is part of a name like any other character.
    #[cfg(not(windows))]
    true
}

fn is_plain_cover_entry(metadata: &std::fs::Metadata, file: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if file { metadata.is_file() } else { metadata.is_dir() }
}

fn open_embedded_cover_file(path: &Path) -> Option<File> {
    if !embedded_cover_path_allowed(path) {
        return None;
    }
    // Walk root-to-leaf without following links before opening the optional
    // artwork. This deliberately doesn't classify OS-mounted filesystems.
    let ancestors: Vec<_> = path.ancestors().take_while(|p| p.has_root()).collect();
    for entry in ancestors.into_iter().rev() {
        let metadata = std::fs::symlink_metadata(entry).ok()?;
        if !is_plain_cover_entry(&metadata, entry == path) {
            return None;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Avoid following a replaced leaf or blocking on a swapped-in FIFO.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).ok()?;
    is_plain_cover_entry(&file.metadata().ok()?, true).then_some(file)
}

/// Read a user-provided lyrics sidecar immediately beside an existing local
/// audio file. No scanning, URLs, UNC/device paths, symlinks or special files.
/// Use the same guarded open as embedded artwork and a strict byte bound.
/// `read` gets one file after another, and whether it is timed, until it finds lyrics.
pub fn read_lyric_sidecar<T>(
    audio: &Path,
    mut read: impl FnMut(bool, Vec<u8>) -> Option<T>,
) -> Option<T> {
    const MAX: u64 = 128 * 1024;
    // Validate the original path without following a saved link or opening an
    // unsupported host/device path. Never inspect unrelated siblings.
    drop(open_embedded_cover_file(audio)?);
    use std::io::Read;
    for (timed, ext) in [
        (false, "xml"),
        (false, "XML"),
        (true, "lrc"),
        (true, "LRC"),
        (false, "txt"),
        (false, "TXT"),
    ] {
        let path=audio.with_extension(ext);
        if path==audio { continue; }
        let Some(file)=open_embedded_cover_file(&path) else {continue;};
        if !file.metadata().is_ok_and(|m|m.len()<=MAX) {continue;}
        let mut bytes=Vec::new();
        if file.take(MAX+1).read_to_end(&mut bytes).is_ok() && bytes.len() as u64<=MAX {
            if let Some(found)=read(timed,bytes) {return Some(found);}
        }
    }
    None
}

/// Read a bounded embedded JPEG/PNG cover from a user-selected local file.
/// This probes metadata only: no audio decode, provider or network request.
pub fn probe_embedded_cover(path: &Path) -> Option<Vec<u8>> {
    guarded(|| Ok(read_embedded_cover(path))).ok()?
}

fn read_embedded_cover(path: &Path) -> Option<Vec<u8>> {
    const MAX: usize = 8 * 1024 * 1024;
    fn select(rev: &MetadataRevision) -> Option<Vec<u8>> {
        rev.visuals().iter()
            .filter(|v| v.data.len() <= MAX &&
                matches!(v.media_type.as_str(), "image/jpeg" | "image/png"))
            .min_by_key(|v| v.usage != Some(StandardVisualKey::FrontCover))
            .map(|v| v.data.to_vec())
    }
    let file = open_embedded_cover_file(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    let ext = extension_of(path);
    if !ext.is_empty() { hint.with_extension(&ext); }
    let limits = MetadataOptions {
        limit_metadata_bytes: Limit::Maximum(MAX),
        limit_visual_bytes: Limit::Maximum(MAX),
    };
    let mut probed = formats()
        .format(&hint, mss, &FormatOptions::default(), &limits).ok()?;
    if let Some(cover) = probed.metadata.get().as_mut()
        .and_then(|m| m.skip_to_latest()).and_then(select) { return Some(cover); }
    probed.format.metadata().skip_to_latest().and_then(select)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_cover_is_local_only_and_missing_is_none() {
        let mut tag = Vec::new();
        // ID3v2.3 APIC front cover, bounded test bytes; underlying file is WAV.
        let payload = [b"\0image/png\0\x03\0".as_slice(), b"synthetic-cover"].concat();
        tag.extend_from_slice(b"APIC");
        tag.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        tag.extend_from_slice(&[0, 0]);
        tag.extend_from_slice(&payload);
        let n=tag.len() as u32;
        let size=[(n>>21) as u8&127,(n>>14) as u8&127,(n>>7) as u8&127,n as u8&127];
        let bytes=[b"ID3\x03\0\0".as_slice(),&size,&tag,&wav()].concat();
        let tmp = std::env::temp_dir();
        #[cfg(unix)]
        let tmp = tmp.canonicalize().unwrap();
        let path=tmp.join(format!("rustify-cover-{}-{}.wav", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::write(&path,&bytes).unwrap();
        let found=probe_embedded_cover(&path);
        std::fs::write(&path,wav()).unwrap();
        let missing=probe_embedded_cover(&path);
        let _=std::fs::remove_file(&path);
        assert_eq!(found.as_deref(),Some(b"synthetic-cover".as_slice()));
        assert!(missing.is_none());
    }

    /// The WAV of the other tests behind an ID3v2.3 tag of Latin-1 text frames.
    fn tagged(frames: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut tag = Vec::new();
        for (id, text) in frames {
            tag.extend_from_slice(*id);
            tag.extend_from_slice(&(text.len() as u32 + 1).to_be_bytes());
            tag.extend_from_slice(&[0, 0, 0]);
            tag.extend_from_slice(text);
        }
        let n = tag.len() as u32;
        let size = [(n >> 21) as u8 & 127, (n >> 14) as u8 & 127, (n >> 7) as u8 & 127, n as u8 & 127];
        [b"ID3\x03\0\0".as_slice(), &size, &tag, &wav()].concat()
    }

    #[test]
    fn text_tags_are_read_with_the_duration() {
        let info = |bytes| probe_source(Box::new(Cursor::new(bytes)), "wav").unwrap();
        assert_eq!(info(wav()), AudioInfo { duration_ms: 2000, ..Default::default() });

        let western = info(tagged(&[(b"TIT2", b"D\xe9j\xe0 vu"), (b"TPE1", b"Beyonc\xe9"), (b"TALB", b" B'Day ")]));
        assert_eq!(western, AudioInfo { title: "Déjà vu".into(), artist: "Beyoncé".into(), album: "B'Day".into(), duration_ms: 2000 });

        // Windows-1251 in a frame that says Latin-1.
        let cyrillic = info(tagged(&[(b"TIT2", b"\xc3\xf0\xf3\xef\xef\xe0 \xea\xf0\xee\xe2\xe8"), (b"TPE2", b"\xca\xe8\xed\xee")]));
        assert_eq!((cyrillic.title.as_str(), cyrillic.artist.as_str(), cyrillic.album.as_str()), ("Группа крови", "Кино", ""));
    }

    #[test]
    fn artwork_lexical_checks_reject_remote_and_device_paths_without_io() {
        for text in [
            "https://example.invalid/audio.wav",
            "file:///tmp/audio.wav",
            "//example.invalid/share/audio.wav",
            r"\\example.invalid\share\audio.wav",
            r"\\?\UNC\example.invalid\share\audio.wav",
            r"\\.\PIPE\audio.wav",
            "relative/audio.wav",
        ] {
            // Check this predicate directly: this test must never access any
            // UNC path or network share, including if the predicate regresses.
            assert!(!embedded_cover_path_allowed(Path::new(text)), "{text:?}");
        }
        #[cfg(windows)]
        {
            assert!(embedded_cover_path_allowed(Path::new(r"C:\music\audio.wav")));
            assert!(!embedded_cover_path_allowed(Path::new(r"C:\music\audio.wav:stream")));
        }
        #[cfg(unix)]
        for text in ["/tmp/music/audio.wav", "/tmp/Live: 2025/audio.wav"] {
            assert!(embedded_cover_path_allowed(Path::new(text)));
        }
    }

    #[cfg(unix)]
    #[test]
    fn artwork_rejects_directories_and_symbolic_leaf_or_parent() {
        use std::os::unix::fs::symlink;
        let tmp = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "rustify-cover-links-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        std::fs::create_dir(&tmp).unwrap();
        let fixture = Fixture(tmp);
        let real = fixture.0.join("real");
        let regular = real.join("audio.wav");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(&regular, wav()).unwrap();
        let leaf = fixture.0.join("leaf.wav");
        let parent = fixture.0.join("parent");
        symlink(&regular, &leaf).unwrap();
        symlink(&real, &parent).unwrap();
        assert!(open_embedded_cover_file(&regular).is_some());
        assert!(open_embedded_cover_file(&leaf).is_none());
        assert!(open_embedded_cover_file(&parent.join("audio.wav")).is_none());
        assert!(open_embedded_cover_file(&real).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn lyric_sidecar_guard_rejects_links_and_oversized_text(){
        use std::os::unix::fs::symlink;
        let dir=std::env::temp_dir().canonicalize().unwrap().join(format!("rustify-sidecar-{}-{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let read_lyric_sidecar=|audio:&Path|read_lyric_sidecar(audio,|timed,bytes|Some((timed,bytes)));
        let audio=dir.join("song.wav");
        std::fs::write(&audio,wav()).unwrap();
        let outside=dir.join("unrelated.txt");
        std::fs::write(&outside,b"not the selected lyrics").unwrap();
        symlink(&outside,audio.with_extension("lrc")).unwrap();
        assert!(read_lyric_sidecar(&audio).is_none());
        std::fs::remove_file(audio.with_extension("lrc")).unwrap();
        std::fs::write(audio.with_extension("lrc"),vec![b'x';128*1024+1]).unwrap();
        assert!(read_lyric_sidecar(&audio).is_none());
        std::fs::remove_file(audio.with_extension("lrc")).unwrap();
        std::fs::write(audio.with_extension("txt"),b"explicit local fixture").unwrap();
        assert_eq!(read_lyric_sidecar(&audio),Some((false,b"explicit local fixture".to_vec())));
        let _=std::fs::remove_dir_all(dir);
    }

    fn wav() -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend(32036u32.to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(32000u32.to_le_bytes());
        for sample in 0i16..16000 {
            bytes.extend(sample.to_le_bytes());
        }
        bytes
    }

    /// A square wave at almost full scale. Every lossy codec overshoots there, as with loud masters.
    #[test]
    fn peaks_above_full_scale_survive_the_decoder() {
        let mut stream = StreamDecoder::open(Box::new(Cursor::new(&include_bytes!("loud.ogg")[..])), "ogg").unwrap();
        let mut peaks = 0;
        loop {
            peaks += stream.samples().iter().filter(|s| s.abs() > 1.01).count();
            if !stream.advance().unwrap() {
                break;
            }
        }
        assert!(peaks > 100, "{peaks} samples above full scale: the rest was cut off, which crackles at any volume");
    }

    const SWEEP_OGG: &[u8] = include_bytes!("../testdata/sweep.ogg");
    const SWEEP_FLAC: &[u8] = include_bytes!("../testdata/sweep.flac");

    fn rest(stream: &mut StreamDecoder) -> Vec<f32> {
        let mut out = stream.samples().to_vec();
        while stream.advance().unwrap() {
            out.extend_from_slice(stream.samples());
        }
        out
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    /// A download that delivers half of the file and then waits for a signal.
    fn half_arrived(data: &'static [u8]) -> (Arc<GrowingAudio>, std::sync::mpsc::Sender<()>) {
        let audio = GrowingAudio::in_memory();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (first, second) = data.split_at(data.len() / 2);
        audio.push(first).unwrap();
        let writer = audio.clone();
        std::thread::spawn(move || {
            let _ = wait.recv();
            for part in second.chunks(4096) {
                writer.push(part).unwrap();
            }
            writer.finish();
        });
        (audio, go)
    }

    #[test]
    fn growing_audio_starts_early_and_matches_the_full_file() {
        for data in [SWEEP_OGG, SWEEP_FLAC] {
            let whole = rest(&mut StreamDecoder::audio(Arc::new(data.to_vec())).unwrap());
            let (audio, go) = half_arrived(data);
            // Opens and decodes although half of the file is still missing.
            let mut stream = StreamDecoder::growing(audio.clone()).unwrap();
            assert!(audio.is_running());
            go.send(()).unwrap();
            let mut got = rest(&mut stream);
            // The end trim is only known once the last page is there, so a
            // streamed Vorbis track can keep a little of its padding.
            assert!(got.len() >= whole.len() && got.len() - whole.len() < 4096 * 2);
            got.truncate(whole.len());
            assert!(close(&got, &whole));
        }
    }

    #[test]
    fn growing_audio_seeks_during_and_after_the_download() {
        for data in [SWEEP_OGG, SWEEP_FLAC] {
            let mut full = StreamDecoder::audio(Arc::new(data.to_vec())).unwrap();
            let whole = rest(&mut StreamDecoder::audio(Arc::new(data.to_vec())).unwrap());
            let rate = full.rate as u64;
            let (audio, go) = half_arrived(data);
            let mut stream = StreamDecoder::growing(audio.clone()).unwrap();
            let mut check = |stream: &mut StreamDecoder, frame: u64| {
                for s in [&mut full, stream] {
                    assert!(s.seek(frame).unwrap());
                    let at = frame as usize * s.channels;
                    let n = s.samples().len();
                    assert!(n > 0 && close(s.samples(), &whole[at..at + n]), "{frame}");
                }
            };
            // Forward, back and to the start within the half that arrived.
            for frame in [rate * 2, rate / 2, 0, rate * 3 / 2, 0, 1] {
                check(&mut stream, frame);
                assert!(audio.is_running());
            }
            // Into the missing half: waits for it instead of failing.
            go.send(()).unwrap();
            check(&mut stream, rate * 5);
            while audio.is_running() {
                std::thread::yield_now();
            }
            for frame in [rate * 4, rate] {
                check(&mut stream, frame);
            }
            assert!(!stream.seek(rate * 600).unwrap());
            assert!(stream.seek(0).unwrap());
        }
    }

    #[test]
    fn interrupted_download_is_an_error_not_the_end_of_the_track() {
        let audio = GrowingAudio::in_memory();
        audio.push(&SWEEP_OGG[..SWEEP_OGG.len() / 2]).unwrap();
        let mut stream = StreamDecoder::growing(audio.clone()).unwrap();
        audio.fail("connection lost");
        let err = loop {
            match stream.advance() {
                Ok(true) => {}
                Ok(false) => panic!("reported a normal end"),
                Err(e) => break e,
            }
        };
        assert!(err.contains("connection lost"), "{err}");
    }

    fn atom(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [&(data.len() as u32 + 8).to_be_bytes()[..], kind, data].concat()
    }

    #[test]
    fn mp4_tables_must_fit_in_the_file() {
        let fits = |kind: &[u8; 4], head: &[u32], entries: usize| {
            let mut data: Vec<u8> = head.iter().flat_map(|n| n.to_be_bytes()).collect();
            data.resize(data.len() + entries, 0);
            let mut file = atom(kind, &data);
            for outer in [b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
                file = atom(outer, &file);
            }
            let file = [atom(b"ftyp", b"M4A \0\0\0\0"), file].concat();
            let len = file.len() as u64;
            let mut source = MediaSourceStream::new(Box::new(Cursor::new(file)), Default::default());
            mp4_tables_fit(&mut source, 0..len, len, 0).unwrap()
        };
        for (kind, entry) in [(b"stts", 8), (b"stsc", 12), (b"stco", 4), (b"co64", 8), (b"trun", 1)] {
            assert!(fits(kind, &[0, 3], 3 * entry));
            assert!(!fits(kind, &[0, u32::MAX], 3 * entry));
        }
        assert!(fits(b"stsz", &[0, 0, 3], 12));
        assert!(!fits(b"stsz", &[0, 0, u32::MAX], 12));
        assert!(fits(b"stsz", &[0, 512, u32::MAX], 0), "one size for all has no table");
    }

    #[test]
    fn mp4_tags_must_fit_in_the_file() {
        let huge = |kind: &[u8; 4], data: &[u8]| {
            [&1u32.to_be_bytes()[..], kind, &(1u64 << 40).to_be_bytes(), data].concat()
        };
        let text = [&[0, 0, 0, 1, 0, 0, 0, 0][..], b"Title"].concat();
        let tags = |list: Vec<u8>| atom(b"meta", &[&[0; 4][..], &list].concat());
        let good = tags(atom(b"ilst", &atom(b"\xa9nam", &atom(b"data", &text))));
        // Nobody reads the inside of these.
        let odd = [atom(b"free", b"odd"), atom(b"ilst", &atom(b"what", b"\xff\xff\xff\xffever, it is"))].concat();
        let name = huge(b"\xa9nam", &huge(b"data", &text));
        let all_huge = huge(b"meta", &[&[0; 4][..], &huge(b"ilst", &name)].concat());
        let empty = [atom(b"free", b""), atom(b"meta", b""), vec![0; 4], huge(b"ilst", &name)].concat();
        // The size of the second atom begins in the first one, and would be a "data" there.
        let across = tags(atom(b"ilst", &[atom(b"\xa9nam", &[0, 0, 0, 1]), b"data\0\0\x01\0\0\0\0\0".to_vec()].concat()));
        for (meta, fine) in [
            (good, true),
            (tags(odd), true),
            (tags([&[0; 4][..], b"ilst"].concat()), true),
            (tags(atom(b"ilst", &atom(b"\xa9nam", &huge(b"data", &text)))), false),
            (tags(atom(b"ilst", &name)), false),
            (all_huge, false),
            (empty, false),
            (across, false),
        ] {
            let ftyp = atom(b"ftyp", b"M4A \0\0\0\0");
            for file in [[ftyp.clone(), meta.clone()].concat(), [ftyp, atom(b"moov", &atom(b"udta", &meta))].concat()] {
                let len = file.len() as u64;
                let mut source = MediaSourceStream::new(Box::new(Cursor::new(file.clone())), Default::default());
                assert_eq!(mp4_tables_fit(&mut source, 0..len, len, 0).unwrap(), fine, "{}", file.escape_ascii());
                // This ends the process when it is let through.
                assert!(decode_file_bytes(file, "m4a").is_err());
            }
        }
    }

    #[test]
    fn damaged_file_is_an_error() {
        let mut bytes = wav();
        bytes[24..28].fill(0); // sample rate
        let path = std::env::temp_dir().join(format!("rustify-damaged-{}.wav", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(probe_info(&path), None);
        assert!(decode_file(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn only_a_file_that_can_be_decoded_is_playable() {
        let path = std::env::temp_dir().join(format!("rustify-playable-{}.wav", std::process::id()));
        let mut plays = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            playable(&path)
        };
        assert_eq!([plays(&wav()), plays(b""), plays(b"RIFF and nothing else")], [true, false, false]);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn packet_seek_and_rewind_after_eof() {
        let mut stream = StreamDecoder::open(Box::new(Cursor::new(wav())), "wav").unwrap();
        assert_eq!(stream.duration_ms, 2000);
        assert!(stream.samples().len() < 16000);
        for frame in [12345, 80, 15999, 0] {
            assert!(stream.seek(frame).unwrap());
            assert_eq!(stream.samples()[0], frame as f32 / 32768.);
            if frame == 15999 {
                assert_eq!(stream.samples().len(), 1);
                assert!(!stream.advance().unwrap());
            }
        }
    }

    #[test]
    fn full_decode_preserves_packet_boundaries() {
        let audio = decode_file_bytes(wav(), "wav").unwrap();
        assert_eq!(audio.samples.len(), 16000);
        for (i, sample) in audio.samples.iter().enumerate() {
            assert_eq!(*sample, i as f32 / 32768.);
        }
    }

    #[test]
    #[ignore = "requires synthetic FLAC and Vorbis fixtures in RUSTIFY_RAM_DIR"]
    fn cached_streams() {
        let dir = std::path::PathBuf::from(std::env::var("RUSTIFY_RAM_DIR").unwrap());
        for name in ["normal", "large", "vorbis", "prefixed"] {
            let path = dir.join(format!("{name}.ogg"));
            let mut stream = StreamDecoder::cached(File::open(&path).unwrap()).unwrap();
            let first = stream.samples().to_vec();
            assert!(first.iter().any(|s| s.abs() > 0.01));
            let rate = stream.rate as u64;
            let end = rate * if name == "large" { 420 } else { 240 };
            for frame in [rate * 115, rate * 2, end - rate / 3] {
                assert!(stream.seek(frame).unwrap(), "{name} seek to {frame}");
                assert!(stream.samples().iter().any(|s| s.abs() > 0.01));
            }
            let mut remaining = stream.samples().len();
            while stream.advance().unwrap() {
                remaining += stream.samples().len();
            }
            let remaining = (remaining / stream.channels) as u64;
            eprintln!("{name} tail: {remaining} of {}", rate / 3);
            assert_eq!(remaining, rate / 3);
            assert!(stream.seek(0).unwrap(), "{name} rewind");
            assert_eq!(stream.samples().len(), first.len());
            assert!(
                first
                    .iter()
                    .zip(stream.samples())
                    .all(|(a, b)| (a - b).abs() < 1e-5),
                "{name} rewind samples"
            );
        }
    }

    #[test]
    #[ignore = "requires 5s stereo 44.1 kHz fixtures in RUSTIFY_RAM_DIR"]
    fn local_streams() {
        let dir = std::path::PathBuf::from(std::env::var("RUSTIFY_RAM_DIR").unwrap());
        for ext in ["wav", "flac", "ogg", "mp3", "m4a", "aac"] {
            let path = dir.join(format!("local.{ext}"));
            let mut reader = StreamDecoder::file(&path).unwrap();
            assert_eq!((reader.rate, reader.channels), (44100, 2));
            for frame in [132300, 0] {
                assert!(reader.seek(frame).unwrap(), "{ext} at {frame}");
                let mut count = reader.samples().len();
                while reader.advance().unwrap() {
                    count += reader.samples().len();
                }
                eprintln!("{ext} at {frame}: {} frames", count / 2);
                assert!((count as u64 / 2).abs_diff(220500 - frame) < 2500);
            }
        }
    }
    /// `RUSTIFY_REAL` is an MP3 file, such as a preview of Spotify.
    #[test]
    #[ignore = "needs a file of Spotify"]
    fn real_previews_can_be_played() {
        let bytes = std::fs::read(std::env::var("RUSTIFY_REAL").unwrap()).unwrap();
        let audio = decode_file_bytes(bytes, "mp3").unwrap();
        let loud = audio.samples.iter().fold(0f32, |a, s| a.max(s.abs()));
        println!("{} ms, loudest {loud}", audio.frames() as u64 * 1000 / audio.sample_rate as u64);
        assert!(loud > 0.01);
    }
}
