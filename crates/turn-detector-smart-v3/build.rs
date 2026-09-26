//! Fetches pipecat smart-turn v3.2 (CPU ONNX) into the shared models dir at build time.
fn main() {
    vesper_build::provide(&[vesper_build::Model {
        file: "smart-turn-v3.onnx",
        url: "https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/main/smart-turn-v3.2-cpu.onnx?download=true",
        size: 8_679_182,
        sha256: Some("2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f"),
    }]);
}
