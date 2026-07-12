//! `smart-turn-v3` backend configuration — deserialised from the parent's
//! `config.toml` `[audio_turn_detector]` block when `backend = "smartv3"`.

use std::path::PathBuf;

use serde::Deserialize;

fn default_threads() -> i16 { 1 }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SmartTurnV3Config {
    /// Optional override path to a smart-turn-v3 ONNX model file. When empty
    /// or non-existent, the binary-embedded blob is used.
    pub model: PathBuf,

    /// Number of intra-op CPU threads for ONNX Runtime.
    /// Each inference is short (~15 ms on a single core); 1 is fine.
    #[serde(default = "default_threads")]
    pub num_threads: i16,
}

impl Default for SmartTurnV3Config {
    fn default() -> Self {
        Self { model: PathBuf::new(), num_threads: default_threads() }
    }
}
