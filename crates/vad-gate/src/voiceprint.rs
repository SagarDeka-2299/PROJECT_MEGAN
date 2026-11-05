//! Enrollment: a recording of the user → the voiceprint the gate compares
//! against (the CAM++ embedding of its voiced frames).

use std::path::{Path, PathBuf};

use crate::campplus::{CamPlus, RATE};

/// Shorter recordings make a weak voiceprint.
pub const MIN_SECONDS: f32 = 8.0;
const MODEL: &str = "campplus-zh-en-advanced";
/// Frames quieter than this are left out of the voiceprint.
const FLOOR_DBFS: f32 = -45.0;

pub struct Enroller(CamPlus);

impl Enroller {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(CamPlus::new("", 2)?))
    }

    /// The voiceprint (unit length) of `pcm` (mono, 16 kHz).
    pub fn voiceprint(&mut self, pcm: &[f32]) -> anyhow::Result<Vec<f32>> {
        let seconds = pcm.len() as f32 / RATE as f32;
        anyhow::ensure!(seconds >= MIN_SECONDS, "need at least {MIN_SECONDS:.0} s of speech, got {seconds:.1} s");
        embed(&mut self.0, pcm)
    }
}

fn embed(model: &mut CamPlus, pcm: &[f32]) -> anyhow::Result<Vec<f32>> {
    model.embed(pcm, FLOOR_DBFS, 300)?.ok_or_else(|| anyhow::anyhow!("too little speech in the recording (needs 3 s above {FLOOR_DBFS} dBFS)"))
}

/// Save the recording and its voiceprint in `dir`; the voiceprint file's path.
pub fn save(dir: &Path, pcm: &[f32], vector: &[f32]) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("enroll.wav"), vesper::audio::wav(pcm, RATE as u32))?;
    let path = dir.join("voiceprint.json");
    let body = serde_json::json!({ "model": MODEL, "dim": vector.len(), "seconds": (pcm.len() as f32 / RATE as f32 * 10.0).round() / 10.0, "vector": vector });
    std::fs::write(&path, serde_json::to_vec(&body)?)?;
    Ok(path)
}

/// The recording the voiceprint at `path` was made from, if it is still there.
pub fn recording(path: &Path) -> Option<Vec<f32>> {
    let bytes = std::fs::read(path.with_file_name("enroll.wav")).ok()?;
    Some(vesper::audio::i16_bytes_to_f32(bytes.get(44..)?))
}

/// The voiceprint at `path`. One made by another model is remade from the
/// `enroll.wav` saved next to it.
pub fn load(path: &Path, model: &mut CamPlus) -> anyhow::Result<Vec<f32>> {
    #[derive(serde::Deserialize)]
    struct File {
        #[serde(default)]
        model: String,
        vector: Vec<f32>,
    }
    let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("voiceprint {}: {e}", path.display()))?;
    let file = serde_json::from_str::<File>(&text).map_err(|e| anyhow::anyhow!("voiceprint {}: {e}", path.display()))?;
    if file.model == MODEL {
        return Ok(file.vector);
    }
    let wav = path.with_file_name("enroll.wav");
    let bytes = std::fs::read(&wav).map_err(|_| anyhow::anyhow!("voiceprint {} is from another model ({}) — enroll your voice again", path.display(), file.model))?;
    let pcm = vesper::audio::i16_bytes_to_f32(bytes.get(44..).unwrap_or_default());
    let vector = embed(model, &pcm)?;
    save(path.parent().unwrap_or(Path::new(".")), &pcm, &vector)?;
    tracing::info!(target: "vad_gate", from = %file.model, "voiceprint remade with CAM++ from the saved recording");
    Ok(vector)
}

/// Against the voice lab's Python (kaldi-native-fbank + onnxruntime) CAM++
/// embedding of the same audio. Needs the model and test audio:
/// `cargo test -p vad-gate -- --ignored`.
#[cfg(test)]
#[test]
#[ignore]
fn matches_the_python_embedding() {
    let wav = std::fs::read("/tmp/voicelab-test/enroll16.wav").unwrap();
    let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8; // afconvert adds chunks before it
    let pcm = vesper::audio::i16_bytes_to_f32(&wav[data..]);
    let python: Vec<f32> = serde_json::from_slice::<serde_json::Value>(&std::fs::read("/tmp/voicelab-test/campplus.json").unwrap()).unwrap()["vector"]
        .as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let ours = embed(&mut CamPlus::new("", 2).unwrap(), &pcm).unwrap();
    let cosine = crate::campplus::cosine(&ours, &python);
    println!("cosine(rust, python) = {cosine:.4}");
    assert!(cosine > 0.99, "{cosine}");
}
