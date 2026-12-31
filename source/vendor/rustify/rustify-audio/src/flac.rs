use crate::ogg::DecodedAudio;

/// Decodes a raw FLAC stream (e.g. PlayPlay-decrypted Spotify FLAC/FLAC 24-bit)
/// into interleaved f32 PCM.
pub fn decode_flac(data: &[u8]) -> Result<DecodedAudio, String> {
    let mut reader = claxon::FlacReader::new(data).map_err(|e| format!("flac header: {e}"))?;
    let info = reader.streaminfo();
    let channels = info.channels as u16;
    let sample_rate = info.sample_rate;
    if channels == 0 || sample_rate == 0 {
        return Err("invalid FLAC stream info".into());
    }
    let bits = info.bits_per_sample.max(1);
    let scale = 1.0f32 / (1u64 << (bits - 1)) as f32;
    let hint_frames = info.samples.unwrap_or(0).min(2_000_000) as usize;
    let mut samples: Vec<f32> = Vec::with_capacity(hint_frames * channels as usize);
    for sample in reader.samples() {
        let s = sample.map_err(|e| format!("flac decode: {e}"))?;
        samples.push(s as f32 * scale);
    }
    Ok(DecodedAudio {
        sample_rate,
        channels,
        samples,
    })
}
