//! # `audio::wave` — Audio Conversion Utilities
//!
//! **WAVE — Waveform Audio Vector Encoding.** The low-level PCM ↔ float
//! conversion layer the whole pipeline depends on: every stage that touches raw
//! audio goes through here to move between the client's i16 byte format and the
//! f32 sample format used internally.
//!
//! ## Formats
//! - **Input from client** : raw i16 PCM bytes, interleaved, little-endian
//! - **Internal processing** : f32 samples, range `[-1.0, 1.0]`
//! - **Output to client**   : raw i16 PCM bytes

/// Raw i16 LE audio arriving in chunks that can split a sample.
#[derive(Debug, Default)]
pub struct PcmPieces {
    odd: Option<u8>,
}

impl PcmPieces {
    /// The whole samples so far; a last odd byte waits for the next chunk.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<f32> {
        let mut bytes = Vec::with_capacity(chunk.len() + 1);
        bytes.extend(self.odd.take());
        bytes.extend_from_slice(chunk);
        if bytes.len() % 2 == 1 {
            self.odd = bytes.pop();
        }
        i16_bytes_to_f32(&bytes)
    }
}

/// Convert a slice of raw i16 PCM **bytes** (little-endian) into a `Vec<f32>`
/// with values normalised to `[-1.0, 1.0]`.
///
/// The byte slice length must be even (pairs of bytes form one i16 sample).
/// Odd-length slices have their trailing byte silently ignored.
///
/// # Example
/// ```
/// use vesper::audio::wave::i16_bytes_to_f32;
/// let bytes: Vec<u8> = vec![0x00, 0x40]; // represents 16384 as i16
/// let samples = i16_bytes_to_f32(&bytes);
/// assert!((samples[0] - 0.5).abs() < 0.001);
/// ```
#[inline]
pub fn i16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|b| {
            let sample = i16::from_le_bytes([b[0], b[1]]);
            sample as f32 / 32768.0
        })
        .collect()
}

/// Convert a slice of f32 samples (`[-1.0, 1.0]`) back into raw i16 PCM **bytes**
/// (little-endian), with proper clipping to prevent wrap-around distortion.
///
/// # Example
/// ```
/// use vesper::audio::wave::f32_to_i16_bytes;
/// let samples = vec![0.5_f32];
/// let bytes = f32_to_i16_bytes(&samples);
/// assert_eq!(bytes.len(), 2);
/// ```
#[inline]
pub fn f32_to_i16_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let val = (clamped * 32767.0) as i16;
        out.extend_from_slice(&val.to_le_bytes());
    }
    out
}

/// Root-mean-square level of `samples` (0.0 for an empty slice).
#[inline]
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Level above which a 30 ms frame counts as voiced (-40 dBFS).
pub const VOICED_RMS: f32 = 0.01;

/// How long the sound in `pcm` lasts: first to last voiced 30 ms frame, in ms
/// (quiet before and after does not count; short gaps inside it do).
pub fn voiced_ms(pcm: &[f32], rate: u32) -> u32 {
    let frame = (rate as usize * 30 / 1000).max(1);
    let loud: Vec<usize> = pcm.chunks(frame).enumerate().filter(|(_, f)| rms(f) > VOICED_RMS).map(|(i, _)| i).collect();
    match (loud.first(), loud.last()) {
        (Some(a), Some(b)) => ((b - a + 1) * 30) as u32,
        _ => 0,
    }
}

/// Bring a short phrase up to speech loudness: scale it until its RMS is
/// `target_dbfs`, by at most `max_gain_db` and never past a −1 dBFS peak.
/// Never makes it quieter. (A TTS may render a hum like "Mm-hmm" 30 dB below
/// its speech.)
pub fn level(pcm: &mut [f32], target_dbfs: f32, max_gain_db: f32) {
    let (level, peak) = (rms(pcm), pcm.iter().fold(0.0f32, |m, x| m.max(x.abs())));
    if level <= 0.0 || peak <= 0.0 {
        return;
    }
    let db = |g: f32| 10f32.powf(g / 20.0);
    let gain = (db(target_dbfs) / level).min(db(max_gain_db)).min(db(-1.0) / peak);
    if gain > 1.0 {
        pcm.iter_mut().for_each(|x| *x *= gain);
    }
}

/// Mono 16-bit PCM WAV file bytes (for upload-style STT APIs).
pub fn wav(pcm: &[f32], rate: u32) -> Vec<u8> {
    let data = f32_to_i16_bytes(pcm);
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

// ── Unit Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #[test]
    fn a_sample_split_across_chunks_survives() {
        let mut pieces = PcmPieces::default();
        let bytes = [0x00, 0x40, 0x00, 0xC0]; // 0.5, -0.5
        assert_eq!(pieces.push(&bytes[..1]), Vec::<f32>::new());
        assert_eq!(pieces.push(&bytes[1..3]), vec![0.5]);
        assert_eq!(pieces.push(&bytes[3..]), vec![-0.5]);
    }

    use super::*;

    #[test]
    fn roundtrip_positive() {
        let original = vec![0.5_f32, -0.25, 0.0, 1.0, -1.0];
        let bytes = f32_to_i16_bytes(&original);
        let recovered = i16_bytes_to_f32(&bytes);
        for (a, b) in original.iter().zip(recovered.iter()) {
            assert!((a - b).abs() < 0.0001, "roundtrip mismatch: {a} vs {b}");
        }
    }

    #[test]
    fn clipping_does_not_panic() {
        let extreme = vec![2.0_f32, -3.5, f32::NAN];
        // NaN clamps to something — no panic
        let _ = f32_to_i16_bytes(&extreme);
    }

    #[test]
    fn rms_of_constant_signal() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5, -0.5, 0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn wav_header_describes_the_samples() {
        let w = wav(&[0.0, 0.5, -0.5], 16_000);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 6);
        assert_eq!(w.len(), 44 + 6);
    }

    #[test]
    fn level_lifts_a_quiet_phrase_to_speech_loudness_within_limits() {
        let tone = |amp: f32| (0..2_400).map(|i| amp * (i as f32 * 0.05).sin()).collect::<Vec<f32>>();
        let mut hum = tone(0.004); // ≈ −51 dBFS RMS
        super::level(&mut hum, -22.0, 30.0);
        assert!((20.0 * rms(&hum).log10() - (-21.0)).abs() < 1.0, "capped at +30 dB");
        let mut quiet = tone(0.02);
        super::level(&mut quiet, -22.0, 30.0);
        assert!((20.0 * rms(&quiet).log10() - (-22.0)).abs() < 0.5, "brought to the target");
        let mut loud = tone(0.9);
        let before = loud.clone();
        super::level(&mut loud, -22.0, 30.0);
        assert_eq!(loud, before, "never quieter");
        let mut spiky = vec![0.001; 2_400];
        spiky[100] = 0.5;
        super::level(&mut spiky, -22.0, 30.0);
        assert!(spiky[100] <= 0.892, "never past −1 dBFS");
    }
}
