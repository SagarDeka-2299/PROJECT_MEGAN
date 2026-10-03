//! Fillers by sound: Google's **speech_embedding** (openWakeWord's ONNX
//! export, Apache-2.0). 16 kHz audio → a 32-band mel spectrogram (10 ms
//! frames) → one 96-number vector per 76-frame window, every 8 frames (80 ms).
//!
//! A phrase is its windows; its averaged window minus a shared baseline
//! [`MU`] ([`vector`]) is what the filler bank compares, by cosine.

use ndarray::{Array2, Array4};
use ort::session::Session;
use ort::value::Value;

const RATE: usize = 16_000;
const BANDS: usize = 32;
const WINDOW: usize = 76;
const STEP: usize = 8;
pub const DIM: usize = 96;
/// Shorter phrases are padded to this (the model needs ≥ 76 frames).
const MIN_S: f32 = 1.2;

/// The mean window over real call audio: removed before comparing, so the
/// part every sound shares does not make everything look alike.
pub const MU: [f32; DIM] = [-9.02931, 16.6774, 4.12081, 0.784307, 6.05926, 20.9255, 8.36667, -4.14062, 5.4554, 13.8407, -16.9032, -2.47816, 7.69795, -4.58602, -2.92102, 3.95802, 2.34422, -4.55942, 5.47995, -10.9903, 2.50034, 17.9409, -12.5155, -0.551404, -5.38992, 10.0423, -21.1537, 5.76496, 8.81652, 0.0523395, -14.567, 10.6678, -22.0176, -3.57257, -9.32259, 5.47155, 28.1366, 21.3307, -1.23607, 26.376, -5.7285, 4.92965, 44.3523, -18.0866, -8.61179, -8.46929, -12.8999, 6.13651, 11.839, -1.34869, -13.5817, 7.65132, 7.46267, -4.094, -14.1612, -17.981, -7.88508, 25.561, -17.8003, -3.52335, 5.25771, 7.54416, 2.27018, -4.46124, 24.5108, 15.458, 1.33747, -10.3424, -5.5961, -7.37081, -1.26163, 17.5407, 5.32683, -10.8212, 21.5084, 2.33066, -4.07042, -3.83522, -21.6471, -32.7961, 7.00189, 16.9719, 16.2033, -6.2297, 9.37418, 3.13174, 2.97657, -6.16623, -0.373684, 30.0904, 2.9829, 16.0365, 20.1652, -21.0354, 5.32358, 20.0918];

pub struct SoundEmbedder {
    mel: Session,
    emb: Session,
}

impl SoundEmbedder {
    pub fn new() -> anyhow::Result<Self> {
        let load = |file: &str| -> anyhow::Result<Session> {
            let path = vesper::resolve_model!(file, None)?;
            Ok(Session::builder()?.with_intra_threads(1)?.with_intra_op_spinning(false)?.with_inter_op_spinning(false)?.commit_from_file(path)?)
        };
        Ok(Self { mel: load("speech-mel.onnx")?, emb: load("speech-embedding.onnx")? })
    }

    /// The windows of `pcm` (mono, 16 kHz): quiet edges trimmed, short
    /// phrases padded.
    pub fn windows(&mut self, pcm: &[f32]) -> anyhow::Result<Vec<Vec<f32>>> {
        let mut x = trim(pcm);
        let min = (MIN_S * RATE as f32) as usize;
        if x.len() < min {
            let pad = min - x.len();
            let mut padded = vec![0.0; pad / 2];
            padded.extend_from_slice(&x);
            padded.resize(min, 0.0);
            x = padded;
        }
        let audio: Vec<f32> = x.iter().map(|v| v * 32_767.0).collect();
        let input = Value::from_array(Array2::from_shape_vec((1, audio.len()), audio)?)?;
        let out = self.mel.run(ort::inputs!["input" => input])?;
        let (_, mel) = out["output"].try_extract_tensor::<f32>()?;
        let mel: Vec<f32> = mel.iter().map(|v| v / 10.0 + 2.0).collect();
        drop(out);
        let frames = mel.len() / BANDS;
        anyhow::ensure!(frames >= WINDOW, "{frames} mel frames: too short");
        let starts: Vec<usize> = (0..=frames - WINDOW).step_by(STEP).collect();
        let mut batch = Vec::with_capacity(starts.len() * WINDOW * BANDS);
        for &s in &starts {
            batch.extend_from_slice(&mel[s * BANDS..(s + WINDOW) * BANDS]);
        }
        let input = Value::from_array(Array4::from_shape_vec((starts.len(), WINDOW, BANDS, 1), batch)?)?;
        let out = self.emb.run(ort::inputs!["input_1" => input])?;
        let (_, e) = out["conv2d_19"].try_extract_tensor::<f32>()?;
        Ok(e.chunks(DIM).map(<[f32]>::to_vec).collect())
    }
}

/// The phrase's averaged window minus the baseline: for a vector index.
pub fn vector(windows: &[Vec<f32>]) -> Vec<f32> {
    let n = windows.len().max(1) as f32;
    (0..DIM).map(|d| windows.iter().map(|w| w[d]).sum::<f32>() / n - MU[d]).collect()
}

/// Drop the quiet edges: 30 ms frames more than 30 dB under the loudest
/// (and under -40 dBFS), keeping a little margin.
fn trim(x: &[f32]) -> Vec<f32> {
    const F: usize = 480;
    let n = x.len() / F;
    if n == 0 {
        return x.to_vec();
    }
    let db: Vec<f32> = x.chunks_exact(F).map(|c| 20.0 * ((c.iter().map(|v| v * v).sum::<f32>() / F as f32).sqrt() + 1e-9).log10()).collect();
    let loudest = db.iter().cloned().fold(f32::MIN, f32::max);
    let on: Vec<usize> = (0..n).filter(|&i| db[i] > (loudest - 30.0).max(-40.0)).collect();
    match (on.first(), on.last()) {
        (Some(&a), Some(&b)) => x[a.saturating_sub(3) * F..(b + 4).min(n) * F].to_vec(),
        _ => x.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phrase_vector_is_its_mean_window_minus_the_baseline() {
        let a = vec![MU.iter().map(|m| m + 1.0).collect::<Vec<f32>>(), MU.iter().map(|m| m + 3.0).collect()];
        assert!(vector(&a).iter().all(|v| (v - 2.0).abs() < 1e-4));
    }
}

/// Against the voice lab's Python windows of the same audio (the lab's
/// matcher.py). Needs the models: `cargo test -p vad-gate -- --ignored`.
#[cfg(test)]
#[test]
#[ignore]
fn matches_the_python_windows() {
    let wav = std::fs::read("/private/tmp/claude-501/oww/mic.wav").unwrap();
    let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
    let pcm = vesper::audio::i16_bytes_to_f32(&wav[data..]);
    let ours = SoundEmbedder::new().unwrap().windows(&pcm[..16_000 * 3]).unwrap();
    let python: Vec<Vec<f32>> = serde_json::from_slice(&std::fs::read("/private/tmp/claude-501/oww/windows.json").unwrap()).unwrap();
    assert_eq!(ours.len(), python.len());
    let worst = ours.iter().zip(&python).flat_map(|(a, b)| a.iter().zip(b).map(|(x, y)| (x - y).abs())).fold(0f32, f32::max);
    println!("windows {} · worst difference {worst}", ours.len());
    assert!(worst < 1e-2, "{worst}");
}
