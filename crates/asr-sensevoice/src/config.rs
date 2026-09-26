//! SenseVoice backend configuration — deserialised from the parent's
//! `config.toml` `[stt.sensevoice]` block when `backend = "sensevoice"`.

use std::path::PathBuf;

use serde::Deserialize;

fn default_threads() -> i32 { 2 }
fn default_language() -> String { "auto".to_string() }
fn default_use_itn() -> bool { true }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SenseVoiceBackendConfig {
    /// Optional override path to a SenseVoice ONNX model (must exist). Empty =
    /// the build-provisioned model.
    pub model: PathBuf,

    /// Optional override path to a SenseVoice tokens file (must exist). Empty =
    /// the build-provisioned tokens.
    pub tokens: PathBuf,

    /// Number of CPU threads to use for inference.
    #[serde(default = "default_threads")]
    pub num_threads: i32,

    /// Language code: `"auto"`, `"zh"`, `"en"`, `"yue"`, `"ja"`, or `"ko"`.
    /// SenseVoice does NOT support Hindi or other languages — use Whisper for those.
    #[serde(default = "default_language")]
    pub language: String,

    /// Inverse text normalisation — emits "10:30 AM" instead of "ten thirty a m".
    #[serde(default = "default_use_itn")]
    pub use_itn: bool,
}

impl Default for SenseVoiceBackendConfig {
    fn default() -> Self {
        Self {
            model: PathBuf::new(),
            tokens: PathBuf::new(),
            num_threads: default_threads(),
            language: default_language(),
            use_itn: default_use_itn(),
        }
    }
}
