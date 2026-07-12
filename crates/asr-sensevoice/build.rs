//! Downloads the sherpa-onnx SenseVoice tarball (~1 GB), extracts only
//! `model.int8.onnx` (~234 MB) and `tokens.txt` (~150 KB), and writes both
//! into `OUT_DIR`. `engine.rs` `include_bytes!`s them.

use std::env;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use bzip2::read::BzDecoder;
use tar::Archive;

const URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17.tar.bz2";
const MODEL_NAME: &str = "model.int8.onnx";
const TOKENS_NAME: &str = "tokens.txt";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VESPER_MODEL_CACHE_DIR");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    let model_target = out_dir.join(MODEL_NAME);
    let tokens_target = out_dir.join(TOKENS_NAME);
    let cache = env::var_os("VESPER_MODEL_CACHE_DIR").map(PathBuf::from);

    if model_target.exists() && tokens_target.exists() {
        return;
    }

    // Try mirror from VESPER_MODEL_CACHE_DIR.
    if let Some(c) = cache.as_ref() {
        let m = c.join(MODEL_NAME);
        let t = c.join(TOKENS_NAME);
        if m.exists() && t.exists() {
            fs::copy(&m, &model_target).expect("copy cached model");
            fs::copy(&t, &tokens_target).expect("copy cached tokens");
            return;
        }
    }

    eprintln!("sensevoice: downloading {URL} (~1.0 GB)…");
    let mut buf = Vec::new();
    ureq::get(URL)
        .call()
        .expect("GET tarball")
        .into_reader()
        .read_to_end(&mut buf)
        .expect("read tarball body");

    eprintln!("sensevoice: extracting model + tokens from tarball…");
    let bz = BzDecoder::new(&buf[..]);
    let mut ar = Archive::new(bz);
    let mut found_model = false;
    let mut found_tokens = false;
    for entry in ar.entries().expect("tar entries") {
        let mut entry = entry.expect("tar entry");
        let path = entry.path().expect("tar path").into_owned();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        match name {
            MODEL_NAME => {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).expect("read model entry");
                fs::write(&model_target, &bytes).expect("write model");
                found_model = true;
            }
            TOKENS_NAME => {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).expect("read tokens entry");
                fs::write(&tokens_target, &bytes).expect("write tokens");
                found_tokens = true;
            }
            _ => {}
        }
        if found_model && found_tokens { break; }
    }
    assert!(found_model, "model.int8.onnx not found in tarball");
    assert!(found_tokens, "tokens.txt not found in tarball");

    if let Some(c) = cache {
        fs::create_dir_all(&c).ok();
        fs::copy(&model_target, c.join(MODEL_NAME)).ok();
        fs::copy(&tokens_target, c.join(TOKENS_NAME)).ok();
    }
}
