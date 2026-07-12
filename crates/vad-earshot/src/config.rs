//! Earshot backend configuration — deserialised from the parent's
//! `config.toml` `[vad]` block when `backend = "earshot"`.

use serde::Deserialize;

fn default_threshold() -> f32 { 0.5 }

#[derive(Debug, Clone, Deserialize)]
pub struct EarshotBackendConfig {
    /// Score threshold above which a frame is considered speech.
    /// Earshot returns scores in `[0, 1]`; 0.5 is the documented default.
    #[serde(default = "default_threshold")]
    pub threshold: f32,
}

impl Default for EarshotBackendConfig {
    fn default() -> Self {
        Self { threshold: default_threshold() }
    }
}
