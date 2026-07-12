//! Engine — ONNX inference over the smart-turn-v3 model.
//!
//! The model expects mono 16 kHz f32 audio of up to 8 seconds. Shorter inputs
//! are zero-padded; longer inputs are trimmed to the tail (the most recent
//! 8 seconds) since end-of-turn is decided at the trailing edge.
//!
//! **Input contract**: every published smart-turn-v3 ONNX export (`v3.0`,
//! `v3.1-cpu/gpu`, `v3.2-cpu/gpu`) consumes a **Whisper-style log-mel
//! spectrogram** under the input name `input_features` with shape
//! `[1, 80, 800]`. The previous version of this file fed a `[1, 1, n_samples]`
//! raw-waveform tensor and silently errored on every call. We now compute the
//! mel features here via [`crate::mel::log_mel_spectrogram`], matching the
//! upstream `inference.py` exactly.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ort::session::{Session, SessionInputValue};
use ort::value::Value;
use tracing::info;

use vesper::traits::AudioTurnDetector;

use crate::config::SmartTurnV3Config;
use crate::mel;

/// Input tensor name expected by every smart-turn-v3 ONNX export.
const INPUT_NAME: &str = "input_features";

/// Register the platform GPU execution provider (CoreML on macOS, CUDA
/// elsewhere) ahead of CPU. ONNX Runtime falls back to CPU automatically if the
/// provider can't initialise, so machines with no accelerator still work.
fn with_accel(
    builder: ort::session::builder::SessionBuilder,
) -> ort::Result<ort::session::builder::SessionBuilder> {
    #[cfg(target_os = "macos")]
    {
        builder.with_execution_providers([ort::execution_providers::CoreML::default().build()])
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder.with_execution_providers([ort::execution_providers::CUDA::default().build()])
    }
}

/// smart-turn-v3 audio end-of-turn detector.
pub struct SmartTurnV3 {
    /// `ort::Session` is `!Sync` on some configurations, so we serialise via a
    /// mutex. Inference is short (~15 ms); contention across sessions is rare.
    session: Arc<Mutex<Session>>,
}

/// Build-time-baked models dir (set by `build.rs`; empty if the fetch was
/// skipped). The ~8.7 MB ONNX is fetched at build time and loaded from disk.
const MODELS_DIR: &str = match option_env!("SMARTV3_MODELS_DIR") {
    Some(d) => d,
    None => "",
};
const SMARTV3_FILE: &str = "smart-turn-v3.onnx";

impl SmartTurnV3 {
    pub fn new(cfg: &SmartTurnV3Config) -> anyhow::Result<Self> {
        // Prefer a user-supplied path if it exists; otherwise use the embedded
        // bytes baked in at build time.
        let override_path = if cfg.model.as_os_str().is_empty() {
            None
        } else {
            Some(cfg.model.as_path())
        };
        let model_path = vesper::model_path::resolve(SMARTV3_FILE, override_path, MODELS_DIR)?;
        let session = with_accel(Session::builder()?)?
            .with_intra_threads(cfg.num_threads.max(1) as usize)?
            .commit_from_file(&model_path)?;

        info!(
            target: "turn_detector_smart_v3",
            model = %model_path.display(),
            input = INPUT_NAME,
            n_mels = mel::N_MELS,
            n_frames = mel::N_FRAMES,
            "✅ smart-turn-v3 detector ready (mel input)"
        );

        Ok(Self {
            session: Arc::new(Mutex::new(session)),
        })
    }

    /// Pad or trim `tail_pcm` to exactly [`mel::N_SAMPLES`] samples (8 s @ 16 kHz),
    /// preferring the **most recent** samples (trim from the front, zero-pad the
    /// front when too short). The mel transform downstream produces exactly
    /// `[1, 80, 800]`, matching the ONNX export's static input shape.
    fn shape_input(tail_pcm: &[f32]) -> Vec<f32> {
        let n = mel::N_SAMPLES;
        if tail_pcm.len() >= n {
            tail_pcm[tail_pcm.len() - n..].to_vec()
        } else {
            let mut out = vec![0.0f32; n];
            let dst_offset = n - tail_pcm.len();
            out[dst_offset..].copy_from_slice(tail_pcm);
            out
        }
    }
}

#[async_trait]
impl AudioTurnDetector for SmartTurnV3 {
    async fn predict(&self, tail_pcm: &[f32]) -> anyhow::Result<f32> {
        if tail_pcm.is_empty() {
            return Ok(0.0);
        }

        let samples = Self::shape_input(tail_pcm);
        let session = self.session.clone();

        // ONNX inference + mel-spec are CPU-bound — keep Tokio worker threads
        // unblocked.
        let prob = tokio::task::spawn_blocking(move || -> anyhow::Result<f32> {
            // smart-turn-v3 expects mel features `[1, 80, 800]` under the input
            // name `input_features` (Whisper feature_extractor parity).
            let mel_features = mel::log_mel_spectrogram(&samples);
            let value = Value::from_array(mel_features)?;
            let inputs: Vec<(&str, SessionInputValue)> =
                vec![(INPUT_NAME, value.view().into())];
            let mut guard = session
                .lock()
                .map_err(|_| anyhow::anyhow!("smart-turn-v3 session mutex poisoned"))?;
            let outputs = guard.run(inputs)?;

            // The model has one output: either logits over [no_eou, eou] (2)
            // or a single probability (1). Read by index; we don't know the name.
            let key = outputs
                .keys()
                .next()
                .ok_or_else(|| anyhow::anyhow!("smart-turn-v3 produced no outputs"))?
                .to_string();
            let (shape, data) = outputs[key.as_str()].try_extract_tensor::<f32>()?;
            let last_dim = *shape.last().unwrap_or(&1) as usize;
            let prob = match last_dim {
                1 => sigmoid(data[data.len() - 1]),
                2 => {
                    // Softmax over the last two values, take class 1 ("eou").
                    let a = data[data.len() - 2];
                    let b = data[data.len() - 1];
                    let m = a.max(b);
                    let ea = (a - m).exp();
                    let eb = (b - m).exp();
                    eb / (ea + eb)
                }
                other => anyhow::bail!(
                    "smart-turn-v3 returned unexpected output trailing dimension `{other}` \
                     (expected 1 or 2)"
                ),
            };
            Ok(prob.clamp(0.0, 1.0))
        })
        .await??;

        info!(target: "turn_detector_smart_v3", prob = format!("{prob:.3}"), "🎧 audio EOU");
        Ok(prob)
    }
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    if x >= 0.0 {
        let z = (-x).exp();
        1.0 / (1.0 + z)
    } else {
        let z = x.exp();
        z / (1.0 + z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigmoid_basics() {
        assert!((sigmoid(0.0) - 0.5).abs() < 1e-6);
        assert!(sigmoid(10.0) > 0.999);
        assert!(sigmoid(-10.0) < 0.001);
    }
}
