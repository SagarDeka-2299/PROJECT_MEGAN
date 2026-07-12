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

/// Generate a silent (zero-valued) f32 audio buffer of `num_samples` length.
/// Used for padding VAD/ASR chunks to exact sizes.
#[inline]
pub fn silent_f32(num_samples: usize) -> Vec<f32> {
    vec![0.0_f32; num_samples]
}

/// Generate a silent i16 PCM byte buffer of `num_bytes` length.
/// `num_bytes` should be even.
#[inline]
pub fn silent_i16_bytes(num_bytes: usize) -> Vec<u8> {
    vec![0u8; num_bytes]
}

// ── Unit Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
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
    fn silent_buffers_have_correct_length() {
        assert_eq!(silent_f32(100).len(), 100);
        assert_eq!(silent_i16_bytes(40).len(), 40);
    }
}
