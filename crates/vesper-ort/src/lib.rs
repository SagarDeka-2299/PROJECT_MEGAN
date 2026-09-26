//! # `vesper-ort` — shared ONNX Runtime session setup
//!
//! ORT is loaded dynamically (`load-dynamic`); the composition root points
//! `ORT_DYLIB_PATH` at the runtime library before any session is created.

use ort::session::builder::SessionBuilder;
use ort::session::Session;

/// A session builder with the platform accelerator (CoreML on macOS, CUDA
/// elsewhere) registered ahead of CPU. ONNX Runtime falls back to CPU by
/// itself when the provider can't initialise, so this works everywhere.
pub fn accelerated(intra_threads: usize) -> ort::Result<SessionBuilder> {
    #[cfg(target_os = "macos")]
    let ep = ort::execution_providers::CoreML::default().build();
    #[cfg(not(target_os = "macos"))]
    let ep = ort::execution_providers::CUDA::default().build();
    Session::builder()?.with_execution_providers([ep])?.with_intra_threads(intra_threads.max(1))
}

/// A plain CPU session builder — for tiny per-frame models (e.g. VAD) where
/// accelerator dispatch overhead would exceed the inference itself.
pub fn cpu(intra_threads: usize) -> ort::Result<SessionBuilder> {
    Session::builder()?.with_intra_threads(intra_threads.max(1))
}
