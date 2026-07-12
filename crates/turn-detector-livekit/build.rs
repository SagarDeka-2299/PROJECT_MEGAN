//! Downloads the three livekit/turn-detector files (v0.2.0-intl tag):
//!   - model_q8.onnx (~391 MB)
//!   - tokenizer.json (~11 MB)
//!   - languages.json (~2.5 KB)
//! into `OUT_DIR` so engine.rs can `include_bytes!` them.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

const FILES: &[(&str, &str, u64)] = &[
    (
        "model_q8.onnx",
        "https://huggingface.co/livekit/turn-detector/resolve/v0.2.0-intl/onnx/model_q8.onnx?download=true",
        391_590_113,
    ),
    (
        "tokenizer.json",
        "https://huggingface.co/livekit/turn-detector/resolve/v0.2.0-intl/tokenizer.json?download=true",
        11_422_335,
    ),
    (
        "languages.json",
        "https://huggingface.co/livekit/turn-detector/resolve/v0.2.0-intl/languages.json?download=true",
        2_508,
    ),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");

    let dir = models_dir();
    println!("cargo:rustc-env=LIVEKIT_MODELS_DIR={}", dir.display());

    if env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!("cargo:warning=turn-detector-livekit: VESPER_SKIP_MODEL_FETCH set — skipping model fetch");
        return;
    }

    fs::create_dir_all(&dir).expect("create models dir");
    for (name, url, size) in FILES {
        let target = dir.join(name);
        if let Err(e) = ensure(*size, &target, url, name, None) {
            panic!("livekit-turn `{name}` download failed: {e}");
        }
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

fn ensure(
    size: u64,
    target: &std::path::Path,
    url: &str,
    name: &str,
    cache: Option<&std::path::Path>,
) -> Result<(), String> {
    if valid(target, size) { return Ok(()); }
    if let Some(c) = cache {
        let p = c.join(name);
        if valid(&p, size) {
            fs::copy(&p, target).map_err(|e| format!("copy cache→out: {e}"))?;
            return Ok(());
        }
    }
    eprintln!("livekit-turn {name}: downloading ({size} bytes)…");
    let mut resp = ureq::get(url).call().map_err(|e| format!("GET: {e}"))?.into_reader();
    let mut bytes = Vec::with_capacity(size as usize);
    resp.read_to_end(&mut bytes).map_err(|e| format!("body: {e}"))?;
    if bytes.len() as u64 != size {
        return Err(format!("size mismatch: got {}, expected {size}", bytes.len()));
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
        fs::copy(target, c.join(name)).ok();
    }
    Ok(())
}

fn valid(path: &std::path::Path, size: u64) -> bool {
    fs::metadata(path).map(|m| m.len() == size).unwrap_or(false)
}
