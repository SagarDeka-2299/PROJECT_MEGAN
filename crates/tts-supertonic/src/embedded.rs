//! Resolves the Supertonic 3 model files, which are **fetched at build time**
//! into the shared models dir (`<cache>/supertonic/`) by `build.rs`. The engine
//! loads them from that directory at runtime — nothing is embedded in the binary
//! and nothing is downloaded at runtime.
//!
//! The build-time directory is baked in via `cargo:rustc-env=SUPERTONIC_DIR`.

use std::path::PathBuf;

use anyhow::Result;

/// Directory the build-time fetch populated (empty if the fetch was skipped).
const SUPERTONIC_DIR: &str = match option_env!("SUPERTONIC_DIR") {
    Some(d) => d,
    None => "",
};

/// Bundled voice-style presets (default = F1).
const VOICE_PRESETS: &[&str] = &["F1", "F2", "M1", "M2", "M3", "M4"];

fn dir() -> Result<PathBuf> {
    if SUPERTONIC_DIR.is_empty() {
        anyhow::bail!(
            "Supertonic models dir not provisioned — the build-time fetch was skipped \
             (VESPER_SKIP_MODEL_FETCH) or the models/ dir wasn't shipped with the binary"
        );
    }
    Ok(PathBuf::from(SUPERTONIC_DIR))
}

/// Directory containing the inference models (ONNX + JSON configs), populated at
/// build time. The upstream loader opens files from here by path.
pub fn extract() -> Result<PathBuf> {
    dir()
}

/// Path to a named voice-style preset JSON.
pub fn voice_style_path(name: &str) -> Result<PathBuf> {
    if !VOICE_PRESETS.contains(&name) {
        anyhow::bail!(
            "unknown Supertonic preset `{name}` (known: {})",
            VOICE_PRESETS.join(", ")
        );
    }
    Ok(dir()?.join(format!("{name}.json")))
}

/// Path to the default preset voice style (F1).
pub fn default_voice_style_path() -> Result<PathBuf> {
    voice_style_path("F1")
}

/// Names of every bundled voice-style preset (display order = catalog order).
pub fn preset_names() -> Vec<&'static str> {
    VOICE_PRESETS.to_vec()
}
