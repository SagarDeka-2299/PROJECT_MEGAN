//! Fetches livekit/turn-detector v0.2.0-intl into `<models>/livekit-turn/` at build time.
use vesper_build::Model;

fn main() {
    vesper_build::provide(&[
        Model {
            file: "livekit-turn/model_q8.onnx",
            url: "https://huggingface.co/livekit/turn-detector/resolve/v0.2.0-intl/onnx/model_q8.onnx?download=true",
            size: 391_590_113,
            sha256: Some("1d6b821600ed656db23f2eef3e364c4ce6e0eddaaa4a890ff908e426b191b3db"),
        },
        Model {
            file: "livekit-turn/tokenizer.json",
            url: "https://huggingface.co/livekit/turn-detector/resolve/v0.2.0-intl/tokenizer.json?download=true",
            size: 11_422_335,
            sha256: Some("55044e425929286bb40326d51453d733c4695a1327927fdc5e86e326b851f8b0"),
        },
        Model {
            file: "livekit-turn/languages.json",
            url: "https://huggingface.co/livekit/turn-detector/resolve/v0.2.0-intl/languages.json?download=true",
            size: 2_508,
            sha256: Some("73cdb0fd33d10dee088ee63b854f4a01efcd3b4d6113c9bfe9ce97268d437f04"),
        },
    ]);
}
