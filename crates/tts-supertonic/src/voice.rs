//! Provider-side voice abstraction. The orchestrator picks one of these and
//! the adapter resolves it into a concrete `voice_styles/*.json` path.
//!
//! Raw audio (`.wav` / `.mp3` / …) is **not** supported yet — upstream
//! ships no `voice_style_encoder.onnx`. The `Custom` branch only accepts a
//! JSON style descriptor. Audio inputs are rejected at construction time so
//! the user gets a clear error instead of an unintelligible voice.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum VoiceSelection {
    /// One of the bundled style descriptors (e.g. `"F1"`, `"M2"`).
    /// Resolved via [`crate::models::voice_style_path`].
    Preset(String),
    /// User-supplied path to a `voice_styles/*.json` descriptor.
    Custom(PathBuf),
}

impl VoiceSelection {
    /// Resolve to an absolute filesystem path.
    pub(crate) fn resolve(&self) -> anyhow::Result<PathBuf> {
        match self {
            VoiceSelection::Preset(name) => crate::models::voice_style_path(name),
            VoiceSelection::Custom(path) => {
                if path.as_os_str().is_empty() {
                    anyhow::bail!(
                        "Supertonic custom voice path is empty — pick a preset or fill the path"
                    );
                }
                let expanded = vesper::model_path::expand_tilde(&path.to_string_lossy());
                if !expanded.exists() {
                    anyhow::bail!(
                        "Supertonic custom voice file does not exist: {}",
                        expanded.display()
                    );
                }
                let ext = expanded
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if matches!(
                    ext.as_str(),
                    "wav" | "mp3" | "flac" | "m4a" | "ogg" | "opus" | "aac" | "aiff"
                ) {
                    anyhow::bail!(
                        "Supertonic doesn't support raw-audio voice cloning yet \
                         — supply a `voice_styles/*.json` style descriptor, or \
                         pick one of the bundled presets ({})",
                        crate::models::preset_names().join(", "),
                    );
                }
                if ext != "json" {
                    anyhow::bail!(
                        "Supertonic custom voice must be a `voice_styles/*.json` \
                         file (got extension `.{ext}`)"
                    );
                }
                Ok(expanded)
            }
        }
    }
}
