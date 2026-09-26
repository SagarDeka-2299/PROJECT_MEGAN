//! Fetches the Gemma 4 GGUF into the shared models dir at build time (the
//! `gemma-e4b` feature picks the larger variant) and bakes its filename.
use vesper_build::Model;

#[cfg(not(feature = "gemma-e4b"))]
const GGUF: Model = Model {
    file: "gemma-4-E2B-it-Q4_K_M.gguf",
    url: "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf?download=true",
    size: 3_106_738_272,
    sha256: Some("740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8"),
};

#[cfg(feature = "gemma-e4b")]
const GGUF: Model = Model {
    file: "gemma-4-E4B-it-Q4_K_M.gguf",
    url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf?download=true",
    size: 4_977_171_584,
    sha256: Some("85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87"),
};

fn main() {
    println!("cargo:rustc-env=LLM_LOCAL_GGUF_FILE={}", GGUF.file);
    vesper_build::provide(&[GGUF]);
}
