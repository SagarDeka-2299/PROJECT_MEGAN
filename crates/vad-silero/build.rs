//! Copies the vendored Silero VAD ONNX (`src/silero_vad.onnx`, ~2.22 MiB) into
//! the shared models dir at build time, so it's loaded from disk at runtime like
//! every other model. No network — the model is committed in-repo. The models
//! dir is baked in via `cargo:rustc-env=SILERO_MODELS_DIR`.

use std::env;
use std::fs;
use std::path::PathBuf;

const FILE: &str = "silero_vad.onnx";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/silero_vad.onnx");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");

    let dir = models_dir();
    println!("cargo:rustc-env=SILERO_MODELS_DIR={}", dir.display());

    if env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!("cargo:warning=vad-silero: VESPER_SKIP_MODEL_FETCH set — skipping model copy");
        return;
    }

    fs::create_dir_all(&dir).expect("create models dir");
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src = manifest.join("src").join(FILE);
    let target = dir.join(FILE);

    let up_to_date = match (fs::metadata(&src), fs::metadata(&target)) {
        (Ok(s), Ok(t)) => s.len() == t.len(),
        _ => false,
    };
    if !up_to_date {
        fs::copy(&src, &target).unwrap_or_else(|e| {
            panic!("vad-silero: copy {} -> {}: {e}", src.display(), target.display())
        });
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
