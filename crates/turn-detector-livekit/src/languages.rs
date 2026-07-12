//! Loader for livekit's `languages.json` — maps ISO-639-1 codes to firing
//! thresholds and (optionally) a display name.
//!
//! The published schema is roughly:
//! ```json
//! {
//!   "en": { "threshold": 0.5, "name": "English" },
//!   "hi": { "threshold": 0.6, "name": "Hindi" },
//!   ...
//! }
//! ```
//! We tolerate small schema variations: any object that has a `threshold` field
//! is accepted; missing entries fall back to [`DEFAULT_THRESHOLD`].

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

pub const DEFAULT_THRESHOLD: f32 = 0.5;

#[derive(Debug, Clone, Deserialize)]
pub struct LanguageEntry {
    #[serde(default = "default_threshold")]
    pub threshold: f32,
}

fn default_threshold() -> f32 { DEFAULT_THRESHOLD }

pub fn load_thresholds(path: &Path) -> anyhow::Result<HashMap<String, f32>> {
    let raw = fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("reading languages.json at `{}`: {e}", path.display()))?;
    parse_thresholds(&raw)
}

pub fn parse_thresholds(raw: &str) -> anyhow::Result<HashMap<String, f32>> {
    let parsed: HashMap<String, LanguageEntry> = serde_json::from_str(raw)
        .map_err(|e| anyhow::anyhow!("parsing languages.json: {e}"))?;
    Ok(parsed.into_iter().map(|(k, v)| (k.to_lowercase(), v.threshold)).collect())
}
