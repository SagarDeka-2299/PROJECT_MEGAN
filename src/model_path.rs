//! # `model_path` — runtime resolver for model-weight files
//!
//! Local ML backends fetch their weights **at build time** into a persistent
//! models dir and ship them as sidecar files alongside the binary. At runtime
//! we only **locate and load** them — we never download. This module is the one
//! place that defines where to look.
//!
//! Resolution order (first existing file wins):
//! 1. an explicit caller/config override path
//! 2. `$VESPER_MODEL_DIR/<file>`
//! 3. `<dir-of-current-exe>/models/<file>` — the shipped distribution layout
//! 4. `<baked_dir>/<file>` — the build-time models dir, baked in by `build.rs`
//! 5. `$VESPER_MODEL_CACHE_DIR/<file>`, then `$HOME/.cache/vesper-models/<file>`
//!
//! Returns a clear error listing the searched paths if none exist — and never
//! falls back to the network, so a provider/repo change can only ever break a
//! fresh *build*, never a running binary.

use std::path::{Path, PathBuf};

/// Locate a model file by name. `override_path` is an optional explicit path
/// (e.g. from config); `baked_dir` is the build-time models dir baked in via
/// `cargo:rustc-env` (pass `""` if none).
pub fn resolve(file: &str, override_path: Option<&Path>, baked_dir: &str) -> anyhow::Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(o) = override_path {
        if !o.as_os_str().is_empty() {
            candidates.push(o.to_path_buf());
        }
    }
    if let Some(d) = std::env::var_os("VESPER_MODEL_DIR") {
        candidates.push(PathBuf::from(d).join(file));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("models").join(file));
        }
    }
    if !baked_dir.is_empty() {
        candidates.push(PathBuf::from(baked_dir).join(file));
    }
    if let Some(d) = std::env::var_os("VESPER_MODEL_CACHE_DIR") {
        candidates.push(PathBuf::from(d).join(file));
    }
    if let Some(h) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(h).join(".cache/vesper-models").join(file));
    }

    for c in &candidates {
        if c.is_file() {
            return Ok(c.clone());
        }
    }
    anyhow::bail!(
        "model `{file}` not found. The build-time fetch may have been skipped, or the \
         `models/` dir wasn't shipped next to the binary. Searched: {candidates:?}"
    );
}

/// The conventional models cache dir used by `build.rs` scripts at build time
/// (`$VESPER_MODEL_CACHE_DIR`, else `$HOME/.cache/vesper-models`, else a tempdir).
pub fn cache_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("VESPER_MODEL_CACHE_DIR") {
        return PathBuf::from(d);
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".cache").join("vesper-models");
    }
    std::env::temp_dir().join("vesper-models")
}

/// Expand a leading `~` / `~/` to `$HOME` (config paths are user-typed).
pub fn expand_tilde(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            PathBuf::from(home).join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    }
}
