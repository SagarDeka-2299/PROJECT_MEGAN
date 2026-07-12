//! Silero backend configuration — deserialised from the parent's
//! `config.toml` `[vad]` block when `backend = "silero"`.

use serde::Deserialize;

fn default_threshold() -> f32 { 0.5 }
fn default_sample_rate() -> u32 { 16_000 }
fn default_num_threads() -> u32 { 1 }

#[derive(Debug, Clone, Deserialize)]
pub struct SileroBackendConfig {
    /// Score threshold above which a frame is considered speech.
    /// Silero VAD returns scores in `[0, 1]`; 0.5 is the community default.
    #[serde(default = "default_threshold")]
    pub threshold: f32,

    /// Native sample rate the model runs at. Silero supports `8000` and `16000`
    /// only. Must match `Spec::input_sample_rate_hz`; if it doesn't,
    /// upstream resampling is the caller's job.
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,

    /// ONNX Runtime intra-op thread count for inference.
    #[serde(default = "default_num_threads")]
    pub num_threads: u32,
}

impl Default for SileroBackendConfig {
    fn default() -> Self {
        Self {
            threshold:   default_threshold(),
            sample_rate: default_sample_rate(),
            num_threads: default_num_threads(),
        }
    }
}
