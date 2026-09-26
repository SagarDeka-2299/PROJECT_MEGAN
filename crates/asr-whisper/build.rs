//! Fetches Whisper-small (q5_1 GGML) into the shared models dir at build time.
fn main() {
    vesper_build::provide(&[vesper_build::Model {
        file: "whisper-small.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin?download=true",
        size: 190_085_487,
        sha256: Some("ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"),
    }]);
}
