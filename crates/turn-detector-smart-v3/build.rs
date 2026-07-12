//! Downloads `smart-turn-v3.2-cpu.onnx` (8.7 MB) into `OUT_DIR` so that
//! `engine.rs` can `include_bytes!` it. Honors `VESPER_MODEL_CACHE_DIR` to share
//! the download across crates / CI runs.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

use sha2::{Digest, Sha256};

const URL: &str = "https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/main/smart-turn-v3.2-cpu.onnx?download=true";
const EXPECTED_SHA256: &str = "2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f";
const EXPECTED_BYTES: u64 = 8_679_182;
const FILE_NAME: &str = "smart-turn-v3.onnx";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");

    let dir = models_dir();
    println!("cargo:rustc-env=SMARTV3_MODELS_DIR={}", dir.display());

    if env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!("cargo:warning=turn-detector-smart-v3: VESPER_SKIP_MODEL_FETCH set — skipping {FILE_NAME}");
        return;
    }

    fs::create_dir_all(&dir).expect("create models dir");
    let target = dir.join(FILE_NAME);
    if let Err(e) = ensure_present(&target, None) {
        panic!("smart-turn-v3 model download failed: {e}");
    }
}

fn models_dir() -> PathBuf {
    if let Some(d) = env::var_os("VESPER_MODEL_CACHE_DIR") {
        return PathBuf::from(d);
    }
    if let Some(h) = env::var_os("HOME") {
        return PathBuf::from(h).join(".cache").join("vesper-models");
    }
    env::temp_dir().join("vesper-models")
}

fn ensure_present(target: &std::path::Path, cache: Option<&std::path::Path>) -> Result<(), String> {
    // Cache hit at the per-crate target path?
    if file_is_valid(target) { return Ok(()); }

    // Cache hit at VESPER_MODEL_CACHE_DIR? Copy into OUT_DIR if so.
    if let Some(cache_dir) = cache {
        let cache_path = cache_dir.join(FILE_NAME);
        if file_is_valid(&cache_path) {
            fs::copy(&cache_path, target).map_err(|e| format!("copy from cache: {e}"))?;
            return Ok(());
        }
    }

    // Download fresh.
    eprintln!("smart-turn-v3: downloading {} ({} bytes)…", URL, EXPECTED_BYTES);
    let mut resp = ureq::get(URL)
        .call()
        .map_err(|e| format!("GET {URL}: {e}"))?
        .into_reader();
    let mut bytes = Vec::with_capacity(EXPECTED_BYTES as usize);
    resp.read_to_end(&mut bytes).map_err(|e| format!("body: {e}"))?;

    // Verify SHA-256.
    let hash = hex_lower(&Sha256::digest(&bytes));
    if hash != EXPECTED_SHA256 {
        return Err(format!(
            "sha256 mismatch: got {hash}, expected {EXPECTED_SHA256}"
        ));
    }
    if bytes.len() as u64 != EXPECTED_BYTES {
        return Err(format!(
            "size mismatch: got {} bytes, expected {EXPECTED_BYTES}",
            bytes.len()
        ));
    }

    // Atomic write.
    let staging = target.with_extension("partial");
    {
        let mut f = fs::File::create(&staging)
            .map_err(|e| format!("create staging: {e}"))?;
        f.write_all(&bytes).map_err(|e| format!("write: {e}"))?;
        f.sync_data().ok();
    }
    fs::rename(&staging, target).map_err(|e| format!("rename: {e}"))?;

    // Mirror to shared cache if set.
    if let Some(cache_dir) = cache {
        fs::create_dir_all(cache_dir).ok();
        fs::copy(target, cache_dir.join(FILE_NAME)).ok();
    }

    Ok(())
}

fn file_is_valid(path: &std::path::Path) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false; };
    meta.len() == EXPECTED_BYTES
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}
