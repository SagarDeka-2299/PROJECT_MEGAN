//! Downloads Kokoro v1.0 weights + voices into `OUT_DIR`.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

const FILES: &[(&str, &str, u64)] = &[
    (
        "kokoro-v1.0.onnx",
        "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.onnx",
        325_532_387,
    ),
    (
        "voices-v1.0.bin",
        "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin",
        28_214_398,
    ),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    let cache = env::var_os("VESPER_MODEL_CACHE_DIR").map(PathBuf::from);

    for (name, url, size) in FILES {
        let target = out_dir.join(name);
        if let Err(e) = ensure(*size, &target, url, name, cache.as_deref()) {
            panic!("kokoro `{name}` download failed: {e}");
        }
    }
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
    eprintln!("kokoro {name}: downloading ({size} bytes)…");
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
