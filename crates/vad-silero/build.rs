//! Copies the vendored Silero VAD ONNX (`src/silero_vad.onnx`, committed
//! in-repo) into the shared models dir at build time — no network.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/silero_vad.onnx");
    let Some(dir) = vesper_build::prepare() else { return };
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/silero_vad.onnx");
    let target = dir.join("silero_vad.onnx");
    println!("cargo:rerun-if-changed={}", target.display());
    let same = matches!((std::fs::metadata(&src), std::fs::metadata(&target)), (Ok(a), Ok(b)) if a.len() == b.len());
    if !same {
        std::fs::create_dir_all(&dir).expect("create models dir");
        std::fs::copy(&src, &target).unwrap_or_else(|e| panic!("copy {} -> {}: {e}", src.display(), target.display()));
    }
}
