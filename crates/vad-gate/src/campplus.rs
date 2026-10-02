//! CAM++ speaker embedding (3D-Speaker "zh_en common advanced", 16 kHz;
//! sherpa-onnx's export) and its input: Kaldi 80-band fbank, as `kaldi-native-fbank` makes
//! it (25 ms frames every 10 ms, Povey window, pre-emphasis 0.97, no dither),
//! mean-normalised over the frames used.
//!
//! Only frames at least `floor_dbfs` loud go into an embedding, so silence
//! doesn't dilute the voice.

use std::path::Path;
use std::sync::Arc;

use ndarray::Array3;
use ort::session::Session;
use ort::value::Value;
use realfft::{RealFftPlanner, RealToComplex};

pub const MODEL_FILE: &str = "campplus-zh-en-advanced.onnx";
pub const RATE: usize = 16_000;
const FRAME: usize = 400;
const SHIFT: usize = 160;
const FFT: usize = 512;
const BANDS: usize = 80;

pub struct CamPlus {
    session: Session,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// `BANDS` rows of (first FFT bin, weights).
    mel: Vec<(usize, Vec<f32>)>,
}

impl CamPlus {
    /// `model`: a path override (empty: `campplus-zh-en-advanced.onnx` in the models dir).
    pub fn new(model: &str, threads: usize) -> anyhow::Result<Self> {
        let override_path = (!model.trim().is_empty()).then(|| Path::new(model.trim()));
        let path = vesper::resolve_model!(MODEL_FILE, override_path)?;
        // No spinning: idle ORT threads would busy-wait between runs and starve the audio tasks.
        let session = Session::builder()?.with_intra_threads(threads.max(1))?.with_intra_op_spinning(false)?.with_inter_op_spinning(false)?.commit_from_file(path)?;
        let window = (0..FRAME).map(|i| (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FRAME - 1) as f32).cos()).powf(0.85)).collect();
        Ok(Self { session, fft: RealFftPlanner::new().plan_fft_forward(FFT), window, mel: mel_banks() })
    }

    /// The unit-length embedding of `pcm`'s frames at least `floor_dbfs`
    /// loud; `None` with fewer than `min_frames` of them.
    pub fn embed(&mut self, pcm: &[f32], floor_dbfs: f32, min_frames: usize) -> anyhow::Result<Option<Vec<f32>>> {
        let feats = self.fbank(pcm, floor_dbfs);
        let frames = feats.len() / BANDS;
        if frames < min_frames.max(1) {
            return Ok(None);
        }
        let mut mean = [0.0f32; BANDS];
        feats.chunks(BANDS).for_each(|f| mean.iter_mut().zip(f).for_each(|(m, v)| *m += v / frames as f32));
        let feats: Vec<f32> = feats.chunks(BANDS).flat_map(|f| f.iter().zip(&mean).map(|(v, m)| v - m).collect::<Vec<_>>()).collect();
        let x = Value::from_array(Array3::from_shape_vec((1, frames, BANDS), feats)?)?;
        let outputs = self.session.run(ort::inputs!["x" => x])?;
        let (_, e) = outputs["embedding"].try_extract_tensor::<f32>()?;
        let norm = e.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
        Ok(Some(e.iter().map(|v| v / norm).collect()))
    }

    /// Log-mel frames (row-major, `BANDS` each) of the loud-enough frames.
    fn fbank(&self, pcm: &[f32], floor_dbfs: f32) -> Vec<f32> {
        let n = if pcm.len() < FRAME { 0 } else { 1 + (pcm.len() - FRAME) / SHIFT };
        let (mut buf, mut spec) = (self.fft.make_input_vec(), self.fft.make_output_vec());
        let mut out = Vec::with_capacity(n * BANDS);
        for f in 0..n {
            let x = &pcm[f * SHIFT..f * SHIFT + FRAME];
            if dbfs(x) < floor_dbfs {
                continue;
            }
            let mean = x.iter().sum::<f32>() / FRAME as f32;
            buf.fill(0.0);
            buf[..FRAME].iter_mut().zip(x).for_each(|(b, v)| *b = v - mean);
            for i in (1..FRAME).rev() {
                buf[i] -= 0.97 * buf[i - 1];
            }
            buf[0] -= 0.97 * buf[0];
            buf[..FRAME].iter_mut().zip(&self.window).for_each(|(b, w)| *b *= w);
            if self.fft.process(&mut buf, &mut spec).is_err() {
                continue;
            }
            for (start, weights) in &self.mel {
                let e: f32 = weights.iter().zip(&spec[*start..]).map(|(w, c)| w * c.norm_sqr()).sum();
                out.push(e.max(f32::EPSILON).ln());
            }
        }
        out
    }
}

pub fn dbfs(x: &[f32]) -> f32 {
    let ms = x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32;
    10.0 * (ms + 1e-12).log10()
}

/// Kaldi's triangular mel filters (20 Hz – Nyquist, `1127 ln(1 + f/700)`).
fn mel_banks() -> Vec<(usize, Vec<f32>)> {
    let mel = |f: f32| 1127.0 * (1.0 + f / 700.0).ln();
    let (low, high) = (mel(20.0), mel(RATE as f32 / 2.0));
    let delta = (high - low) / (BANDS + 1) as f32;
    (0..BANDS)
        .map(|b| {
            let (left, center, right) = (low + b as f32 * delta, low + (b + 1) as f32 * delta, low + (b + 2) as f32 * delta);
            let weights: Vec<(usize, f32)> = (0..FFT / 2)
                .filter_map(|i| {
                    let m = mel(i as f32 * RATE as f32 / FFT as f32);
                    (m > left && m < right).then(|| (i, if m <= center { (m - left) / (center - left) } else { (right - m) / (right - center) }))
                })
                .collect();
            let start = weights.first().map_or(0, |w| w.0);
            (start, weights.into_iter().map(|w| w.1).collect())
        })
        .collect()
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_filters_cover_the_band_in_order() {
        let banks = mel_banks();
        assert_eq!(banks.len(), BANDS);
        assert!(banks.windows(2).all(|w| w[0].0 <= w[1].0), "filters rise with frequency");
        assert!(banks.iter().all(|(_, w)| !w.is_empty() && w.iter().all(|v| (0.0..=1.0).contains(v))));
    }
}
