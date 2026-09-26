//! Whisper backend configuration — deserialised from the parent's
//! `config.toml` `[asr]` block when `backend = "whisper"`.

use std::path::PathBuf;

use serde::Deserialize;

fn default_threads() -> i32 { 2 }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WhisperBackendConfig {
    /// Optional override path to a GGML model file. Leave empty to use the
    /// build-provisioned Whisper-small Q5_1 (fetched at build time, loaded from disk).
    pub model: PathBuf,

    /// Number of CPU threads to use for inference.
    #[serde(default = "default_threads")]
    pub num_threads: i32,

    /// Language code (e.g. `"en"`, `"hi"`, `"zh"`). `None` = auto-detect.
    /// See <https://github.com/openai/whisper#available-models-and-languages>
    /// for the full list of 99 supported codes.
    #[serde(default)]
    pub language: Option<String>,

    /// `true` = translate any source language to English instead of transcribing.
    /// `false` = transcribe in the source language.
    #[serde(default)]
    pub translate: bool,

    /// Offload inference to the GPU when a GPU backend was compiled in (Metal /
    /// CUDA / Vulkan). whisper.cpp falls back to CPU automatically if no device
    /// is available; set `false` to force CPU even in a GPU build. Has no effect
    /// in a CPU-only build.
    #[serde(default = "default_use_gpu")]
    pub use_gpu: bool,
}

fn default_use_gpu() -> bool { true }

impl Default for WhisperBackendConfig {
    fn default() -> Self {
        Self {
            model: PathBuf::new(),
            num_threads: default_threads(),
            language: None,
            translate: false,
            use_gpu: default_use_gpu(),
        }
    }
}
