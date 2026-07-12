//! Downloads `ggml-small-q5_1.bin` (190 MB) into `OUT_DIR` so the engine can
//! `include_bytes!` it. HuggingFace doesn't publish SHA-256 in its tree API,
//! so we only verify size.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

const URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin?download=true";
const EXPECTED_BYTES: u64 = 190_085_487;
const FILE_NAME: &str = "whisper-small.bin";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");

    // Fetch the GGML at build time into the shared models dir; the runtime loads
    // it from there. Bake the dir so the runtime resolver knows the default path.
    let dir = models_dir();
    println!("cargo:rustc-env=WHISPER_MODELS_DIR={}", dir.display());

    if env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!("cargo:warning=asr-whisper: VESPER_SKIP_MODEL_FETCH set — skipping {FILE_NAME}");
        return;
    }

    fs::create_dir_all(&dir).expect("create models dir");
    let target = dir.join(FILE_NAME);
    if let Err(e) = ensure(&target, None) {
        panic!("whisper-small download failed: {e}");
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

fn ensure(target: &std::path::Path, cache: Option<&std::path::Path>) -> Result<(), String> {
    if valid(target) { return Ok(()); }
    if let Some(c) = cache {
        let p = c.join(FILE_NAME);
        if valid(&p) {
            fs::copy(&p, target).map_err(|e| format!("copy cache→out: {e}"))?;
            return Ok(());
        }
    }

    eprintln!("whisper-small: downloading {URL} (~{} MB)…", EXPECTED_BYTES / 1_048_576);
    let mut resp = ureq::get(URL).call().map_err(|e| format!("GET: {e}"))?.into_reader();
    let mut bytes = Vec::with_capacity(EXPECTED_BYTES as usize);
    resp.read_to_end(&mut bytes).map_err(|e| format!("body: {e}"))?;
    if bytes.len() as u64 != EXPECTED_BYTES {
        return Err(format!("size mismatch: got {}, expected {EXPECTED_BYTES}", bytes.len()));
    }

    let staging = target.with_extension("partial");
    {
        let mut f = fs::File::create(&staging).map_err(|e| format!("create: {e}"))?;
        f.write_all(&bytes).map_err(|e| format!("write: {e}"))?;
        f.sync_data().ok();
    }
    fs::rename(&staging, target).map_err(|e| format!("rename: {e}"))?;
    if let Some(c) = cache {
        fs::create_dir_all(c).ok();
        fs::copy(target, c.join(FILE_NAME)).ok();
    }
    Ok(())
}

fn valid(path: &std::path::Path) -> bool {
    fs::metadata(path).map(|m| m.len() == EXPECTED_BYTES).unwrap_or(false)
}
