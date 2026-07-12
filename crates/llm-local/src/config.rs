//! Configuration for the local GGUF LLM backend.

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LocalLlmConfig {
    /// Explicit GGUF path override. Empty → resolve the build-time-provisioned
    /// model via [`vesper::model_path::resolve`].
    pub model_path: PathBuf,

    /// Context window size (tokens).
    pub n_ctx: u32,

    /// Maximum number of tokens to generate per turn.
    pub max_tokens: i32,

    /// Number of transformer layers to offload to the GPU (Metal). A high value
    /// offloads everything; ignored when built without the `metal` feature.
    pub n_gpu_layers: u32,
}

impl Default for LocalLlmConfig {
    fn default() -> Self {
        Self {
            model_path: PathBuf::new(),
            n_ctx: 4096,
            max_tokens: 512,
            n_gpu_layers: 999,
        }
    }
}
