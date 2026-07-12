//! # `traits::speech_synth` — SpeechSynth (TTS interface)
//!
//! **SpeechSynth** is the text-to-speech interface — it converts text into
//! spoken audio. Defined as an async trait so any TTS backend (Triton,
//! ElevenLabs, Kokoro, etc.) can be injected.

use async_trait::async_trait;

/// Injectable TTS interface.
///
/// Implement this to plug in a real speech synthesis backend.
/// The `synthesize` method receives a text sentence and returns
/// a `Vec<f32>` of audio samples at the configured TTS sample rate.
#[async_trait]
pub trait SpeechSynth: Send + Sync + 'static {
    /// Synthesize speech from a text sentence.
    ///
    /// # Arguments
    /// * `text` — a single sentence (already split by [`Clause`])
    ///
    /// # Returns
    /// * `Ok(samples)` — normalised f32 audio at the TTS sample rate
    /// * `Err(_)`      — backend error
    ///
    /// [`Clause`]: crate::audio::Clause
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>>;
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub TTS that generates a short low-amplitude sine burst to simulate audio
/// output.  Use this during development to hear the pipeline "fire" without a
/// real TTS backend.
pub struct SineSynth {
    /// Sample rate this stub pretends to produce (matches `Spec::tts_sample_rate_hz`).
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
        // Produce 100 ms of very quiet pseudo-noise (deterministic, not truly random)
        let num_samples = (self.sample_rate_hz as f32 * 0.1) as usize;
        let samples: Vec<f32> = (0..num_samples)
            .map(|i| {
                // Simple 440 Hz sine wave at 5% amplitude — audible but not jarring
                let t = i as f32 / self.sample_rate_hz as f32;
                0.05 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
            })
            .collect();
        Ok(samples)
    }
}
