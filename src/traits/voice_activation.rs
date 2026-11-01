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

    /// How late speech is reported relative to the audio it describes (a VAD
    /// that decides over windows); Pulse's pre-roll grows by this much.
    fn lag_ms(&self) -> u32 {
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

    /// A split the gate has made (oldest first); each taken once.
    fn take_split(&self) -> Option<VoiceSplit> {
        None
    }

    /// Whether the audio of the last [`Self::filter`] held a voice that is
    /// not the user's (a speaker gate tells them apart); taken once.
    fn heard_other(&self) -> bool {
        false
    }
}

/// Split audio for whoever records the call (`at`: mic samples from the start).
#[derive(Debug, Clone)]
pub enum SplitAudio {
    /// Each voice's audio from `at`.
    Voices(u64, Vec<Vec<f32>>),
    /// What went to STT, from `at`.
    Sent(u64, Vec<f32>),
}

/// Part of the mic split into voices (see [`VoiceActivation::take_split`]).
#[derive(Debug, Clone, Default)]
pub struct VoiceSplit {
    /// Each voice's level over the hop.
    pub levels: Vec<f32>,
    /// Which voice is the user's (`None`: none of them).
    pub user: Option<usize>,
    /// Where the split audio starts in the mic stream, in samples, and its length.
    pub at: u64,
    pub hop: usize,
    /// Each voice's audio over the hop.
    pub voices: Vec<Vec<f32>>,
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
