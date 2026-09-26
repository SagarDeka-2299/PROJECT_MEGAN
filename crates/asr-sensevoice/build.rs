//! Fetches the sherpa-onnx SenseVoice release tarball (~1 GB) at build time and
//! extracts only `model.int8.onnx` + `tokens.txt` into `<models>/sensevoice/`.
//! The download is streamed through bzip2 + tar straight to disk (never held in
//! RAM) and the tarball itself is not kept.
use std::fs;

const URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17.tar.bz2";
const TARBALL_BYTES: u64 = 1_047_870_769;
const WANTED: [&str; 2] = ["model.int8.onnx", "tokens.txt"];

fn main() {
    let Some(root) = vesper_build::prepare() else { return };
    let dir = root.join("sensevoice");
    let targets = WANTED.map(|f| dir.join(f));
    for t in &targets {
        println!("cargo:rerun-if-changed={}", t.display());
    }
    if targets.iter().all(|t| t.is_file()) {
        return;
    }
    fs::create_dir_all(&dir).expect("create sensevoice dir");
    if let Err(e) = fetch(&dir) {
        panic!("sensevoice: {e}\nURL: {URL}");
    }
}

fn fetch(dir: &std::path::Path) -> Result<(), String> {
    println!("cargo:warning=fetching SenseVoice tarball ({:.1} GB)…", TARBALL_BYTES as f64 / 1e9);
    let body = ureq::get(URL).call().map_err(|e| format!("GET: {e}"))?.into_reader();
    // ponytail: no published digest to pin; bzip2's per-block CRC still rejects
    // a corrupted download.
    let mut ar = tar::Archive::new(bzip2::read::BzDecoder::new(body));
    let mut found = 0;
    for entry in ar.entries().map_err(|e| format!("tar: {e}"))? {
        let entry = entry.map_err(|e| format!("tar entry: {e}"))?;
        let name = entry.path().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        let Some(name) = name.filter(|n| WANTED.contains(&n.as_str())) else { continue };
        let target = dir.join(&name);
        let staging = target.with_extension("partial");
        vesper_build::stream_to_file(entry, &staging)?;
        fs::rename(&staging, &target).map_err(|e| format!("rename: {e}"))?;
        found += 1;
        if found == WANTED.len() {
            return Ok(());
        }
    }
    Err(format!("tarball ended without {WANTED:?}"))
}
