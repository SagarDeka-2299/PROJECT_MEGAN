//! Voices out of the gate's window: **Conv-TasNet** (Asteroid, noisy
//! 3-speaker Libri3Mix at 16 kHz; `export_convtasnet.py`) splits it into 3
//! voices, each fitted back to its level in the mix.

use std::path::Path;

use ndarray::Array2;
use ort::session::Session;
use ort::value::Value;

pub const MODEL_FILE: &str = "convtasnet-libri3mix-16k.onnx";

pub struct Splitter(Session);

impl Splitter {
    pub fn new(threads: usize) -> anyhow::Result<Self> {
        let path = vesper::resolve_model!(MODEL_FILE, None::<&Path>)?;
        let session = Session::builder()?.with_intra_threads(threads.max(1))?.with_intra_op_spinning(false)?.with_inter_op_spinning(false)?.commit_from_file(path)?;
        let mut s = Self(session);
        s.voices(&[0.0; crate::WINDOW])?; // the first run is the slow one: not on a live hop
        Ok(s)
    }

    /// The voices of `mix`. The model's scale and sign are arbitrary: each
    /// voice is fitted to the mix (least squares; a negative gain flips it).
    pub fn voices(&mut self, mix: &[f32]) -> anyhow::Result<Vec<Vec<f32>>> {
        let x = Value::from_array(Array2::from_shape_vec((1, mix.len()), mix.to_vec())?)?;
        let outputs = self.0.run(ort::inputs!["mix" => x])?;
        let (shape, out) = outputs["voices"].try_extract_tensor::<f32>()?;
        let t = shape[2] as usize;
        Ok(out
            .chunks(t)
            .map(|v| {
                let v = &v[..t.min(mix.len())];
                let gain = dot(mix, v) / dot(v, v).max(1e-9);
                v.iter().map(|s| s * gain).collect()
            })
            .collect())
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
