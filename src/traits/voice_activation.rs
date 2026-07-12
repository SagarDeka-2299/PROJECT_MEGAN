//! # `traits::voice_activation` — VoiceActivation (VAD interface)
//!
//! **VoiceActivation** is the voice-activity-detection interface — it reports
//! whether a given audio chunk is speech or silence. An injectable async trait
//! so the real VAD model (Silero ONNX, WebRTC VAD, etc.) can be swapped in at
//! runtime.

use async_trait::async_trait;

/// Injectable VAD interface.
///
/// Implement this trait to provide a real VAD backend (e.g. Silero ONNX via
/// the `ort` crate, WebRTC VAD, or a trivial energy threshold).
///
/// The `is_speech` method receives a fixed-size f32 audio chunk matching
/// `Spec::vad_chunk_duration_ms` and returns `true` if it
/// contains human speech.
#[async_trait]
pub trait VoiceActivation: Send + Sync + 'static {
    /// Returns `true` if the given audio chunk contains speech.
    ///
    /// # Arguments
    /// * `chunk` — normalised f32 samples in `[-1.0, 1.0]`
    async fn is_speech(&self, chunk: &[f32]) -> bool;
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub VAD that classifies any chunk with RMS energy above a tiny threshold
/// as speech.  Useful for local development without a real model.
pub struct EnergyVad {
    /// Energy threshold above which audio is considered speech.
    /// Default: `0.01` (1% of max amplitude).
    pub threshold: f32,
}

impl Default for EnergyVad {
    fn default() -> Self {
        Self { threshold: 0.01 }
    }
}

#[async_trait]
impl VoiceActivation for EnergyVad {
    async fn is_speech(&self, chunk: &[f32]) -> bool {
        if chunk.is_empty() {
            return false;
        }
        let rms = (chunk.iter().map(|&s| s * s).sum::<f32>() / chunk.len() as f32).sqrt();
        rms > self.threshold
    }
}
