//! `livekit/turn-detector` backend configuration — deserialised from the
//! parent's `config.toml` `[text_turn_detector]` block when `backend = "livekit"`.

use std::path::PathBuf;

use serde::Deserialize;

fn default_threads() -> i16 { 1 }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LiveKitTurnConfig {
    /// Optional override path to `model_q8.onnx`. Leave empty to use the
    /// binary-embedded blob.
    pub model: PathBuf,

    /// Optional override path to `tokenizer.json`. Empty = use embedded.
    pub tokenizer: PathBuf,

    /// Optional override path to `languages.json`. Empty = use embedded.
    pub languages_json: PathBuf,

    /// Number of intra-op CPU threads for ONNX Runtime.
    #[serde(default = "default_threads")]
    pub num_threads: i16,
}

impl Default for LiveKitTurnConfig {
    fn default() -> Self {
        Self {
            model: PathBuf::new(),
            tokenizer: PathBuf::new(),
            languages_json: PathBuf::new(),
            num_threads: default_threads(),
        }
    }
}
