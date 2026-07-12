//! Fetches the Gemma 4 GGUF at BUILD time into the persistent models cache dir,
//! and bakes that dir + filename into the binary via `cargo:rustc-env`. The
//! runtime loads (mmaps) the file from disk — it never downloads. A
//! provider/repo change therefore breaks only a fresh build, never a running
//! binary.
//!
//! Set `VESPER_SKIP_MODEL_FETCH=1` to skip the (multi-GB) download — useful for
//! fast API compile-checks. The runtime will then error if the model is used
//! before being provisioned.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

struct Spec {
    file: &'static str,
    url: &'static str,
    size: u64,
}

fn spec() -> Spec {
    #[cfg(feature = "gemma-e4b")]
    {
        Spec {
            file: "gemma-4-E4B-it-Q4_K_M.gguf",
            url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf?download=true",
            size: 4_977_169_568,
        }
    }
    #[cfg(not(feature = "gemma-e4b"))]
    {
        Spec {
            file: "gemma-4-E2B-it-Q4_K_M.gguf",
            url: "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf?download=true",
            size: 3_106_736_256,
        }
    }
}

fn cache_dir() -> PathBuf {
    if let Some(d) = env::var_os("VESPER_MODEL_CACHE_DIR") {
        return PathBuf::from(d);
    }
    if let Some(h) = env::var_os("HOME") {
        return PathBuf::from(h).join(".cache").join("vesper-models");
    }
    env::temp_dir().join("vesper-models")
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=VESPER_SKIP_MODEL_FETCH");

    let dir = cache_dir();
    let s = spec();
    // Bake the models dir + filename so the runtime resolver knows the default location.
    println!("cargo:rustc-env=LLM_LOCAL_MODELS_DIR={}", dir.display());
    println!("cargo:rustc-env=LLM_LOCAL_GGUF_FILE={}", s.file);

    if env::var_os("VESPER_SKIP_MODEL_FETCH").is_some() {
        println!(
            "cargo:warning=llm-local: VESPER_SKIP_MODEL_FETCH set — skipping {} download",
            s.file
        );
        return;
    }

    let target = dir.join(s.file);
    if file_ok(&target, s.size) {
        return;
    }
    fs::create_dir_all(&dir).expect("create models cache dir");
    eprintln!(
        "llm-local: downloading {} ({:.1} GB) — one-time build-time fetch…",
        s.file,
        s.size as f64 / 1e9
    );
    if let Err(e) = download(s.url, &target, s.size) {
        panic!("llm-local: Gemma GGUF download failed: {e}\nURL: {}", s.url);
    }
}

fn download(url: &str, target: &Path, size: u64) -> Result<(), String> {
    let resp = ureq::get(url).call().map_err(|e| format!("GET: {e}"))?;
    let staging = target.with_extension("partial");
    {
        let mut f = fs::File::create(&staging).map_err(|e| format!("create: {e}"))?;
        let mut reader = resp.into_reader();
        // Stream to disk (don't buffer multi-GB in RAM).
        std::io::copy(&mut reader, &mut f).map_err(|e| format!("stream copy: {e}"))?;
        f.flush().ok();
        f.sync_data().ok();
    }
    let got = fs::metadata(&staging).map(|m| m.len()).unwrap_or(0);
    if got != size {
        let _ = fs::remove_file(&staging);
        return Err(format!("size mismatch: got {got}, expected {size}"));
    }
    fs::rename(&staging, target).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

fn file_ok(p: &Path, size: u64) -> bool {
    fs::metadata(p).map(|m| m.len() == size).unwrap_or(false)
}
