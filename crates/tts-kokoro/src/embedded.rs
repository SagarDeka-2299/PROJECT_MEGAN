//! Runtime extraction of binary-baked Kokoro v1.0 model + voices.
//!
//! `kokoros::TTSKoko::new` takes paths. We materialize the embedded bytes
//! into a cache dir once and hand back paths.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};

const KOKORO_ONNX: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/kokoro-v1.0.onnx"));
const KOKORO_VOICES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/voices-v1.0.bin"));

fn cache_root() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("vesper")
        .join("embedded")
        .join("kokoro")
}

fn write_if_changed(target: &std::path::Path, contents: &[u8]) -> Result<()> {
    if let Ok(meta) = fs::metadata(target) {
        if meta.len() as usize == contents.len() { return Ok(()); }
    }
    let staging = target.with_extension("partial");
    {
        let mut f = fs::File::create(&staging)
            .with_context(|| format!("create {}", staging.display()))?;
        f.write_all(contents)
            .with_context(|| format!("write {}", staging.display()))?;
        f.sync_data().ok();
    }
    fs::rename(&staging, target)
        .with_context(|| format!("rename → {}", target.display()))?;
    Ok(())
}

/// Returns `(model_path, voices_path)`, extracting each from the embedded
/// blobs on first call.
pub fn extract() -> Result<(PathBuf, PathBuf)> {
    let dir = cache_root();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let model = dir.join("kokoro-v1.0.onnx");
    let voices = dir.join("voices-v1.0.bin");
    write_if_changed(&model, KOKORO_ONNX)?;
    write_if_changed(&voices, KOKORO_VOICES)?;
    Ok((model, voices))
}
