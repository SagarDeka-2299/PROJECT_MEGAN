//! Runtime cache-extract for embedded model blobs.
//!
//! Some upstream loaders (sherpa-rs, kokoros, parts of Supertonic) call
//! `fopen()` directly and refuse to accept a `&[u8]`. For those we write the
//! `include_bytes!`-baked blob into a per-user cache directory on first use
//! and hand back the file path. Subsequent launches detect the file is up to
//! date by size and skip the write.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};

/// Where the cache lives on each platform:
/// - macOS: `~/Library/Caches/vesper/embedded/`
/// - Linux: `$XDG_CACHE_HOME/vesper/embedded/` (default `~/.cache/...`)
/// - Windows: `%LOCALAPPDATA%\vesper\embedded\`
fn cache_root() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("vesper")
        .join("embedded")
}

/// Write `contents` to the cache under `name`, returning the path. If the
/// file already exists with the same length, no write happens. The file is
/// never re-checksummed at runtime — the build script already verifies the
/// embedded blob, and length-equality is enough to detect corruption from
/// truncated writes.
pub fn extract_to_cache(name: &str, contents: &'static [u8]) -> Result<PathBuf> {
    let root = cache_root();
    fs::create_dir_all(&root)
        .with_context(|| format!("creating cache dir {}", root.display()))?;

    let target = root.join(name);
    if let Ok(meta) = fs::metadata(&target) {
        if meta.len() as usize == contents.len() {
            tracing::debug!(target: "embedded_models", path = %target.display(), "cache hit");
            return Ok(target);
        }
    }

    // Atomic write: stage to a tempfile in the same dir, then rename.
    let staging = root.join(format!("{name}.partial"));
    {
        let mut f = fs::File::create(&staging)
            .with_context(|| format!("creating {}", staging.display()))?;
        f.write_all(contents)
            .with_context(|| format!("writing {}", staging.display()))?;
        f.sync_data().ok();
    }
    fs::rename(&staging, &target)
        .with_context(|| format!("renaming {} → {}", staging.display(), target.display()))?;
    tracing::info!(
        target: "embedded_models",
        path = %target.display(),
        bytes = contents.len(),
        "extracted embedded model"
    );
    Ok(target)
}

/// Convenience: extract several files at once into a single subdirectory.
/// Returns the directory path containing all files.
pub fn extract_dir(subdir: &str, files: &[(&str, &'static [u8])]) -> Result<PathBuf> {
    let dir = cache_root().join(subdir);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    for (name, contents) in files {
        let target = dir.join(name);
        if let Ok(meta) = fs::metadata(&target) {
            if meta.len() as usize == contents.len() {
                continue;
            }
        }
        let staging = dir.join(format!("{name}.partial"));
        {
            let mut f = fs::File::create(&staging)
                .with_context(|| format!("creating {}", staging.display()))?;
            f.write_all(contents)
                .with_context(|| format!("writing {}", staging.display()))?;
            f.sync_data().ok();
        }
        fs::rename(&staging, &target).with_context(|| {
            format!("renaming {} → {}", staging.display(), target.display())
        })?;
    }
    Ok(dir)
}
