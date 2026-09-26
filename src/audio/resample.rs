//! # `audio::resample` — band-limited mono resampler
//!
//! One shared sinc resampler (via `rubato`) for the whole workspace: Chorus
//! uses it to bring TTS audio to `Spec::output_sample_rate_hz`, the TTS
//! fallback wrapper uses it to match a secondary provider's rate to the
//! primary's. Backends never resample themselves.

use anyhow::Result;
use rubato::{
    Resampler as _, SincFixedIn, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

const CHUNK: usize = 1024;

/// Reusable mono resampler for one fixed `input_rate → output_rate` pair.
/// Identity (no work, just a copy) when the rates match.
pub struct Resampler {
    input_rate: u32,
    output_rate: u32,
    inner: Option<SincFixedIn<f32>>,
    /// Input carried over between [`Resampler::process_chunk`] calls.
    pending: Vec<f32>,
}

impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Result<Self> {
        anyhow::ensure!(input_rate > 0 && output_rate > 0, "sample rates must be > 0");
        let inner = if input_rate == output_rate {
            None
        } else {
            let params = SincInterpolationParameters {
                sinc_len: 256,
                f_cutoff: 0.95,
                interpolation: SincInterpolationType::Linear,
                oversampling_factor: 256,
                window: WindowFunction::BlackmanHarris2,
            };
            Some(SincFixedIn::<f32>::new(
                output_rate as f64 / input_rate as f64,
                1.0,
                params,
                CHUNK,
                1,
            )?)
        };
        Ok(Self { input_rate, output_rate, inner, pending: Vec::with_capacity(CHUNK * 2) })
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    pub fn output_rate(&self) -> u32 {
        self.output_rate
    }

    /// Resample one complete mono buffer. The filter delay is trimmed and the
    /// result has exactly `len * out / in` samples (rounded).
    pub fn process(&mut self, src: &[f32]) -> Result<Vec<f32>> {
        let Some(r) = self.inner.as_mut() else {
            return Ok(src.to_vec());
        };
        if src.is_empty() {
            return Ok(Vec::new());
        }
        let expected =
            (src.len() as f64 * self.output_rate as f64 / self.input_rate as f64).round() as usize;
        let delay = r.output_delay();
        let mut out = Vec::with_capacity(expected + delay + CHUNK);

        let mut chunks = src.chunks_exact(CHUNK);
        for chunk in &mut chunks {
            out.extend_from_slice(&r.process(&[chunk], None)?[0]);
        }
        let tail = chunks.remainder();
        if !tail.is_empty() {
            out.extend_from_slice(&r.process_partial(Some(&[tail]), None)?[0]);
        }
        // Push zeros until the delayed tail has been emitted.
        while out.len() < expected + delay {
            out.extend_from_slice(&r.process_partial::<&[f32]>(None, None)?[0]);
        }
        r.reset();

        out.drain(..delay.min(out.len()));
        out.truncate(expected);
        Ok(out)
    }
}

impl Resampler {
    /// Streaming variant for live audio (e.g. mic capture in 10–20 ms chunks):
    /// keeps filter state and leftover input between calls and appends the
    /// resampled output to `out`. Do not mix with [`Resampler::process`] on the
    /// same instance (that one resets state per call).
    pub fn process_chunk(&mut self, src: &[f32], out: &mut Vec<f32>) -> Result<()> {
        let Some(r) = self.inner.as_mut() else {
            out.extend_from_slice(src);
            return Ok(());
        };
        self.pending.extend_from_slice(src);
        let mut used = 0;
        while self.pending.len() - used >= CHUNK {
            out.extend_from_slice(&r.process(&[&self.pending[used..used + CHUNK]], None)?[0]);
            used += CHUNK;
        }
        self.pending.drain(..used);
        Ok(())
    }
}

/// One-shot convenience: resample `src` from `from` Hz to `to` Hz.
pub fn resample(src: &[f32], from: u32, to: u32) -> Result<Vec<f32>> {
    Resampler::new(from, to)?.process(src)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(sr: u32, hz: f32, secs: f32) -> Vec<f32> {
        let n = (sr as f32 * secs) as usize;
        (0..n).map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / sr as f32).sin()).collect()
    }

    #[test]
    fn identity_is_a_copy() {
        let x = tone(16_000, 440.0, 0.1);
        assert_eq!(resample(&x, 16_000, 16_000).unwrap(), x);
    }

    #[test]
    fn length_and_energy_are_preserved() {
        let x = tone(44_100, 440.0, 0.5);
        let y = resample(&x, 44_100, 16_000).unwrap();
        assert_eq!(y.len(), 8_000);
        let (ex, ey) = (crate::audio::wave::rms(&x), crate::audio::wave::rms(&y[800..7_200]));
        assert!((ex - ey).abs() < 0.05, "rms {ex} vs {ey}");
    }

    #[test]
    fn streaming_matches_rate_over_many_small_chunks() {
        let x = tone(48_000, 440.0, 1.0);
        let mut r = Resampler::new(48_000, 16_000).unwrap();
        let mut out = Vec::new();
        for c in x.chunks(480) {
            r.process_chunk(c, &mut out).unwrap();
        }
        // All but < one internal chunk of input has been converted.
        assert!((15_600..=16_000).contains(&out.len()), "{}", out.len());
        let mut id = Resampler::new(16_000, 16_000).unwrap();
        let mut same = Vec::new();
        id.process_chunk(&[0.5; 7], &mut same).unwrap();
        assert_eq!(same, vec![0.5; 7]);
    }

    #[test]
    fn delay_is_trimmed() {
        // A tone starting at t=0 must not begin with a run of filter-delay zeros.
        let y = resample(&tone(22_050, 440.0, 0.2), 22_050, 16_000).unwrap();
        assert!(y[..40].iter().any(|s| s.abs() > 0.1));
    }
}
