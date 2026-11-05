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

    /// How far apart reports can be (a VAD that decides a step at a time):
    /// Pulse's silence timeout stays well above this, or it would run out
    /// between reports while the user is speaking.
    fn report_ms(&self) -> u32 {
        0
    }

    /// Told before each chunk whether the assistant is speaking: a speaker
    /// gate may judge more leniently then (the user's voice arrives mixed
    /// with the assistant's own, and a missed barge-in is worse than a pause).
    fn assistant_speaking(&self, _on: bool) {}

    /// The audio Pulse uses (and hands STT) for `chunk`, in `(audio, is_speech)`
    /// pieces. A plain VAD passes `chunk` through; a speaker gate
    /// may return it in bigger steps (nothing until it has a whole hop).
    async fn filter(&self, chunk: &[f32]) -> anyhow::Result<Vec<(Vec<f32>, bool)>> {
        Ok(vec![(chunk.to_vec(), self.is_speech(chunk).await?)])
    }

    /// Whether the audio of the last [`Self::filter`] held a voice that is
    /// not the user's (a speaker gate tells them apart); taken once.
    fn heard_other(&self) -> bool {
        false
    }
}

/// Audio for whoever records the call (`at`: mic samples from the start).
#[derive(Debug, Clone)]
pub enum TrackAudio {
    /// What the VAD handed Pulse, from `at`: the mic, or the voice isolated from it.
    Heard(u64, Vec<f32>),
    /// What went to STT, from `at`.
    Sent(u64, Vec<f32>),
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
