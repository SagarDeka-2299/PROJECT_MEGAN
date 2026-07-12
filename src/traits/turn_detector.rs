//! # `traits::turn_detector` — End-of-Turn Detection Interfaces
//!
//! Two complementary detectors decide whether the user has finished speaking
//! *earlier* than the silence-timeout fallback in [`crate::stages::pulse`].
//!
//! - [`AudioTurnDetector`] runs continuously on a rolling tail of speech audio
//!   (e.g. `pipecat-ai/smart-turn-v3`). Catches prosodic cues — falling pitch,
//!   trailing breath — that text cannot see.
//! - [`TextTurnDetector`] runs after each STT update on the rolling transcript
//!   (e.g. `livekit/turn-detector`). Catches lexical cues — completed clauses,
//!   sentence-final phrases.
//!
//! [`crate::stages::verdict`] consumes both probabilities. The LLM fires
//! **early** only when both detectors agree above their thresholds; otherwise
//! it waits for the existing silence-timeout slow path.

use async_trait::async_trait;

/// Audio-based end-of-turn detector.
///
/// Reads a tail of the user's recent speech (mono 16 kHz f32, up to ~8 s) and
/// returns `P(user has finished their turn)`.
#[async_trait]
pub trait AudioTurnDetector: Send + Sync + 'static {
    /// # Arguments
    /// * `tail_pcm` — mono 16 kHz f32 samples in `[-1.0, 1.0]`. The caller
    ///   guarantees this is the most recent N seconds of speech-tagged audio.
    ///
    /// # Returns
    /// Probability in `[0.0, 1.0]` that the user has ended their turn.
    async fn predict(&self, tail_pcm: &[f32]) -> anyhow::Result<f32>;
}

/// Text-based end-of-turn detector.
///
/// Reads the rolling transcript (most recent turns) and a language hint and
/// returns `P(end-of-turn token follows next)`.
#[async_trait]
pub trait TextTurnDetector: Send + Sync + 'static {
    /// # Arguments
    /// * `transcript_turns` — most recent turns in chronological order, oldest
    ///   first. Implementations may truncate (livekit caps to 6 turns / 128 tokens).
    /// * `language` — ISO-639-1 code (e.g. `"en"`, `"hi"`). Used to select a
    ///   per-language threshold and any language-specific preprocessing.
    ///
    /// # Returns
    /// Raw probability in `[0.0, 1.0]`. Thresholding is the caller's job via
    /// [`Self::threshold`].
    async fn predict(
        &self,
        transcript_turns: &[String],
        language: &str,
    ) -> anyhow::Result<f32>;

    /// Recommended firing threshold for the given language.
    ///
    /// `livekit/turn-detector` ships per-language thresholds in `languages.json`;
    /// implementations should read those and return the relevant entry, falling
    /// back to a sensible default (e.g. 0.5) for unknown languages.
    fn threshold(&self, language: &str) -> f32;
}
