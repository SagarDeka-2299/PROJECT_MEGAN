//! # `vesper-build` — build-time model provisioning
//!
//! Every backend crate that needs weights calls [`provide`] from its
//! `build.rs`. Files are fetched **once, at build time**, into the shared
//! models dir, streamed straight to disk (never buffered in RAM), verified by
//! size and SHA-256, and moved into place atomically. The dir is baked into the
//! crate as `cargo:rustc-env=VESPER_BAKED_MODELS_DIR`, which the runtime resolver
//! (`vesper::model_path::resolve`) searches. Nothing is ever `include_bytes!`d.
//! A [`Model::file`] may include a subdir (`livekit-turn/tokenizer.json`), so
//! generic names never collide in the shared dir.
//!
//! - `VESPER_MODEL_CACHE_DIR` — models dir (default `~/.cache/vesper-models`).
//! - `VESPER_SKIP_MODEL_FETCH=1` — skip all fetches (fast compile checks).
//!
//! Deleting a model file re-runs the build script and refetches it.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// One file to provision.
pub struct Model {
    /// Path relative to the models dir (may contain a subdir).
    pub file: &'static str,
    pub url: &'static str,
    pub size: u64,
    /// Lower-case hex SHA-256. `None` only where upstream publishes no digest.
    pub sha256: Option<&'static str>,
}

/// The shared models dir. Must match `vesper::model_path::cache_dir`.
pub fn models_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("VESPER_MODEL_CACHE_DIR") {
        return PathBuf::from(d);
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".cache").join("vesper-models");
    }
    std::env::temp_dir().join("vesper-models")
}

/// Emit the common rerun triggers and bake the models dir as
/// `VESPER_BAKED_MODELS_DIR`. Returns the dir, or `None` when fetching is
/// skipped (`VESPER_SKIP_MODEL_FETCH`).
pub fn prepare() -> Option<PathBuf> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");
    let dir = models_dir();
    println!("cargo:rustc-env=VESPER_BAKED_MODELS_DIR={}", dir.display());
    if std::env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!("cargo:warning=VESPER_SKIP_MODEL_FETCH set — models not fetched");
        return None;
    }
    Some(dir)
}

/// Fetch every missing model into the models dir and bake the dir.
pub fn provide(models: &[Model]) {
    let Some(dir) = prepare() else { return };
    for m in models {
        let target = dir.join(m.file);
        println!("cargo:rerun-if-changed={}", target.display());
        if fs::metadata(&target).map(|md| md.len() == m.size).unwrap_or(false) {
            continue;
        }
        if let Err(e) = fetch(m, &target) {
            panic!("fetching model `{}` failed: {e}\nURL: {}", m.file, m.url);
        }
    }
}

/// Stream `m.url` to `target`, verifying size and SHA-256 before the atomic rename.
pub fn fetch(m: &Model, target: &Path) -> Result<(), String> {
    println!("cargo:warning=fetching {} ({:.1} MB)…", m.file, m.size as f64 / 1e6);
    let reader = ureq::get(m.url).call().map_err(|e| format!("GET: {e}"))?.into_reader();
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let staging = target.with_extension("partial");
    let result = (|| {
        let (got, sha) = stream_to_file(reader, &staging)?;
        if got != m.size {
            return Err(format!("size mismatch: got {got}, expected {}", m.size));
        }
        if let Some(want) = m.sha256 {
            if sha != want {
                return Err(format!("sha256 mismatch: got {sha}, expected {want}"));
            }
        }
        fs::rename(&staging, target).map_err(|e| format!("rename: {e}"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    result
}

/// Copy `reader` into a new file, returning `(bytes, sha256_hex)`.
pub fn stream_to_file(mut reader: impl Read, path: &Path) -> Result<(u64, String), String> {
    let file = fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut w = HashWriter { inner: io::BufWriter::new(file), hasher: Sha256::new() };
    let n = io::copy(&mut reader, &mut w).map_err(|e| format!("download: {e}"))?;
    let file = w.inner.into_inner().map_err(|e| format!("flush: {e}"))?;
    file.sync_data().ok();
    Ok((n, format!("{:x}", w.hasher.finalize())))
}

struct HashWriter<W: Write> {
    inner: W,
    hasher: Sha256,
}

impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_hashes_what_it_writes() {
        let path = std::env::temp_dir().join("vesper-build-test.bin");
        let (n, sha) = stream_to_file(&b"abc"[..], &path).unwrap();
        assert_eq!(n, 3);
        assert_eq!(sha, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        fs::remove_file(path).ok();
    }
}
