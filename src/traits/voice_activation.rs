//! # `traits::voice_activation` — VoiceActivation (VAD interface)
//!
//! **VoiceActivation** is the voice-activity-detection interface — it reports
//! whether a given audio chunk is speech or silence.

use async_trait::async_trait;

/// Injectable VAD interface.
///
/// `is_speech` receives one fixed-size f32 chunk (`Spec::vad_chunk_duration_ms`)
/// and reports whether it contains speech. A model failure is an `Err` — never
/// a silent `false` — so the pipeline can surface it.
#[async_trait]
pub trait VoiceActivation: Send + Sync + 'static {
    /// # Arguments
    /// * `chunk` — normalised f32 samples in `[-1.0, 1.0]`
    async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool>;
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub VAD that classifies any chunk with RMS energy above a threshold as
/// speech. Useful for local development without a real model.
pub struct EnergyVad {
    /// Energy threshold above which audio is considered speech (default 0.01).
    pub threshold: f32,
}

impl Default for EnergyVad {
    fn default() -> Self {
        Self { threshold: 0.01 }
    }
}

#[async_trait]
impl VoiceActivation for EnergyVad {
    async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool> {
        Ok(crate::audio::wave::rms(chunk) > self.threshold)
    }
}
