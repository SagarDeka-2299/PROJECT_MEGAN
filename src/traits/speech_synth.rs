//! # `traits::speech_synth` — SpeechSynth (TTS interface)
//!
//! **SpeechSynth** converts one sentence of text into spoken audio.

use async_trait::async_trait;

/// Injectable TTS interface.
#[async_trait]
pub trait SpeechSynth: Send + Sync + 'static {
    /// Synthesize one sentence (already split by [`Clause`]).
    ///
    /// Returns normalised f32 mono audio at [`Self::sample_rate_hz`].
    /// Mark retry-safe failures with [`crate::error::transient`].
    ///
    /// [`Clause`]: crate::audio::Clause
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>>;

    /// Native output rate of [`Self::synthesize`]. The pipeline resamples to
    /// `Spec::output_sample_rate_hz` itself, so backends never resample.
    fn sample_rate_hz(&self) -> u32;
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub TTS that emits a short, quiet 440 Hz tone per sentence so the
/// pipeline audibly "fires" without a real backend.
pub struct SineSynth {
    pub sample_rate_hz: u32,
}

impl Default for SineSynth {
    fn default() -> Self {
        Self { sample_rate_hz: 22_050 }
    }
}

#[async_trait]
impl SpeechSynth for SineSynth {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        if text.trim().is_empty() {
            return Ok(vec![]);
        }
        let sr = self.sample_rate_hz as f32;
        let n = (sr * 0.1) as usize;
        Ok((0..n)
            .map(|i| 0.05 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin())
            .collect())
    }

    fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }
}
