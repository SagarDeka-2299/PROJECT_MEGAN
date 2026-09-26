//! Locates the Supertonic 3 files, fetched at build time into
//! `<models>/supertonic/` and loaded from disk at runtime (see `build.rs`).

use std::path::{Path, PathBuf};

use anyhow::Result;

/// Bundled voice-style presets (default = F1).
const VOICE_PRESETS: &[&str] = &["F1", "F2", "M1", "M2", "M3", "M4"];

/// The directory holding the ONNX graphs + JSON configs. A non-empty
/// `override_dir` must contain them.
pub fn onnx_dir(override_dir: &Path) -> Result<PathBuf> {
    let probe = (!override_dir.as_os_str().is_empty()).then(|| override_dir.join("tts.json"));
    let tts_json = vesper::resolve_model!("supertonic/tts.json", probe.as_deref())?;
    Ok(tts_json.parent().map(Path::to_path_buf).unwrap_or_default())
}

/// Path to a named voice-style preset JSON.
pub fn voice_style_path(name: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        VOICE_PRESETS.contains(&name),
        "unknown Supertonic preset `{name}` (known: {})",
        VOICE_PRESETS.join(", ")
    );
    vesper::resolve_model!(&format!("supertonic/{name}.json"), None)
}

/// Names of every bundled voice-style preset (display order = catalog order).
pub fn preset_names() -> &'static [&'static str] {
    VOICE_PRESETS
}
