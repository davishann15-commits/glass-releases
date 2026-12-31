//! Ogg Vorbis decoding and audio playback for the Rust Spotify engine.

pub mod eq;
pub mod flac;
pub mod growing;
pub mod local;
mod loudness;
mod mix;
pub mod ogg;
mod pitch;
pub mod playback;
pub mod tap;
#[cfg(target_os = "linux")]
mod pulse;
mod spectrum;
mod speech;
pub mod text;
pub use spectrum::Spectrum;

pub use eq::{EqShared, EQ_BANDS, EQ_FREQUENCIES, EQ_MAX_DB};
pub use flac::decode_flac;
pub use growing::GrowingAudio;
pub use local::{decode_file, decode_file_bytes, probe_info, AudioInfo, StreamDecoder, MAX_SHIFT, SONG_PACE};
pub use loudness::measure;
pub use mix::{Blend, Curve, CurvePoint, EqBlend, FilterBlend, VolumeBlend};
pub use ogg::{decode_ogg_vorbis, vorbis_info, DecodedAudio};
pub use playback::Player;

/// Detects Ogg/FLAC by magic and decodes into interleaved f32 PCM.
pub fn decode_audio(data: &[u8]) -> Result<DecodedAudio, String> {
    let flac_magic = data.starts_with(b"fLaC")
        || data
            .windows(4)
            .take(64)
            .any(|w| w == b"fLaC");
    if flac_magic {
        decode_flac(data)
    } else {
        decode_ogg_vorbis(data)
    }
}
