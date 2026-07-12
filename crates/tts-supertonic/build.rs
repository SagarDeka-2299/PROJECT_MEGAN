//! Downloads all Supertonic 3 files into `OUT_DIR`.
//!
//! Four ONNX models, two JSON configs, plus one preset voice style so the
//! crate is immediately usable without the user supplying a clone target.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

/// `expected_size == 0` means "accept any size ≥ MIN_VOICE_BYTES" — used for
/// voice-style presets where the exact byte counts aren't known upstream.
const MIN_VOICE_BYTES: u64 = 1_000;

const FILES: &[(&str, &str, u64)] = &[
    (
        "duration_predictor.onnx",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/onnx/duration_predictor.onnx?download=true",
        3_700_147,
    ),
    (
        "text_encoder.onnx",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/onnx/text_encoder.onnx?download=true",
        36_416_150,
    ),
    (
        "vector_estimator.onnx",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/onnx/vector_estimator.onnx?download=true",
        256_534_781,
    ),
    (
        "vocoder.onnx",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/onnx/vocoder.onnx?download=true",
        101_424_195,
    ),
    (
        "tts.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/onnx/tts.json?download=true",
        8_253,
    ),
    (
        "unicode_indexer.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/onnx/unicode_indexer.json?download=true",
        277_676,
    ),
    // Voice-style presets — six bundled voices. Sizes pinned where known,
    // 0 (≥ MIN_VOICE_BYTES) for the rest until we extract exact numbers.
    (
        "F1.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/voice_styles/F1.json?download=true",
        292_046,
    ),
    (
        "F2.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/voice_styles/F2.json?download=true",
        0,
    ),
    (
        "M1.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/voice_styles/M1.json?download=true",
        0,
    ),
    (
        "M2.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/voice_styles/M2.json?download=true",
        0,
    ),
    (
        "M3.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/voice_styles/M3.json?download=true",
        0,
    ),
    (
        "M4.json",
        "https://huggingface.co/Supertone/supertonic-3/resolve/main/voice_styles/M4.json?download=true",
        0,
    ),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");

    // Fetch all Supertonic files at build time into the shared models dir (under a
    // `supertonic/` subdir); the runtime loads them from there. Bake the dir.
    let dir = models_dir().join("supertonic");
    println!("cargo:rustc-env=SUPERTONIC_DIR={}", dir.display());

    if env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!("cargo:warning=tts-supertonic: VESPER_SKIP_MODEL_FETCH set — skipping model fetch");
        return;
    }

    fs::create_dir_all(&dir).expect("create models dir");
    for (name, url, size) in FILES {
        let target = dir.join(name);
        if let Err(e) = ensure(*size, &target, url, name, None) {
            panic!("supertonic `{name}` download failed: {e}");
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
    eprintln!(
        "supertonic {name}: downloading{}",
        if size == 0 { "".into() } else { format!(" ({size} bytes)") }
    );
    let mut resp = ureq::get(url).call().map_err(|e| format!("GET: {e}"))?.into_reader();
    let mut bytes = Vec::with_capacity(size.max(MIN_VOICE_BYTES) as usize);
    resp.read_to_end(&mut bytes).map_err(|e| format!("body: {e}"))?;
    if size > 0 && bytes.len() as u64 != size {
        return Err(format!("size mismatch: got {}, expected {size}", bytes.len()));
    }
    if size == 0 && (bytes.len() as u64) < MIN_VOICE_BYTES {
        return Err(format!(
            "downloaded `{name}` looks empty ({} bytes < {MIN_VOICE_BYTES})",
            bytes.len()
        ));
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
    fs::metadata(path)
        .map(|m| {
            if size == 0 {
                m.len() >= MIN_VOICE_BYTES
            } else {
                m.len() == size
            }
        })
        .unwrap_or(false)
}
