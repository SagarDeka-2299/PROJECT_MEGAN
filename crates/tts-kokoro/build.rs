//! Fetches Kokoro v1.0 (model + voices) into `<models>/kokoro/` at build time.
use vesper_build::Model;

// ponytail: size-only check — the GitHub release publishes no digest; pin a
// SHA-256 here once one is recorded from a trusted download.
fn main() {
    vesper_build::provide(&[
        Model {
            file: "kokoro/kokoro-v1.0.onnx",
            url: "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.onnx",
            size: 325_532_387,
            sha256: None,
        },
        Model {
            file: "kokoro/voices-v1.0.bin",
            url: "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin",
            size: 28_214_398,
            sha256: None,
        },
    ]);
}
