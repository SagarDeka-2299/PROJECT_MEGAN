//! Silero VAD engine — implements [`VoiceActivation`] over `ort` + the
//! bundled Silero v6.x ONNX model.
//!
//! Silero's contract:
//! - **512 samples (32 ms) @ 16 kHz** or **256 samples (32 ms) @ 8 kHz** per call.
//! - Inputs: `input` (audio with leading `context_size` tail), `state` (LSTM
//!   h+c stacked, shape `[2, 1, 128]`), `sr` (i64 sample rate).
//! - Outputs: `output` (speech prob), `stateN` (next LSTM state).
//!
//! The VESPER pipeline feeds chunks of `Spec::vad_chunk_duration_ms`
//! (default 30 ms = 480 samples — *not* aligned with Silero's 512 samples @ 16k).
//! This engine therefore internally accumulates incoming samples and drains
//! exact-size frames from the head. The latest frame score determines the
//! returned `is_speech` decision.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ndarray::{Array, Array1, Array2, ArrayD};
use ort::session::{Session, SessionInputValue};
use ort::value::Value;
use tracing::info;

use vesper::traits::VoiceActivation;

use crate::config::SileroBackendConfig;

/// Silero v6.2.1 ONNX (~2.22 MiB). Vendored in-repo, copied to the shared models
/// dir at build time and loaded from disk at runtime (dir baked by `build.rs`).
const MODELS_DIR: &str = match option_env!("SILERO_MODELS_DIR") {
    Some(d) => d,
    None => "",
};
const SILERO_FILE: &str = "silero_vad.onnx";

/// Silero VAD backend.
///
/// `ort::Session` is `Send` but the run path requires `&self` (which our trait
/// also gives us via `&self`); we still wrap in a `Mutex` to serialise the
/// caller-owned state tensor and audio buffer alongside it. Inference is
/// ~189 µs/frame so contention is negligible in practice.
pub struct SileroVad {
    inner: Arc<Mutex<SileroState>>,
    threshold: f32,
    frame_samples: usize,
    context_size: usize,
}

struct SileroState {
    session: Session,
    /// LSTM state — shape `[2, 1, 128]` (h and c stacked on dim-0).
    state: ArrayD<f32>,
    /// Trailing `context_size` samples of the previous frame — prepended to
    /// the next inference input.
    context: Array1<f32>,
    /// `[sample_rate]` i64 tensor reused across calls.
    sample_rate_tensor: Array1<i64>,
    /// Sample accumulator (we get arbitrary chunk sizes from upstream).
    buffer: Vec<f32>,
    /// Last inference result; returned until the next frame completes.
    last_score: f32,
}

impl SileroVad {
    /// Construct from a [`SileroBackendConfig`].
    pub fn new(cfg: &SileroBackendConfig) -> anyhow::Result<Self> {
        if cfg.sample_rate != 16_000 && cfg.sample_rate != 8_000 {
            anyhow::bail!(
                "Silero VAD supports sample_rate = 8000 or 16000 only, got {}",
                cfg.sample_rate
            );
        }

        let model_path = vesper::model_path::resolve(SILERO_FILE, None, MODELS_DIR)?;
        let session = Session::builder()?
            .with_intra_threads(cfg.num_threads.max(1) as usize)?
            .commit_from_file(&model_path)?;

        let frame_samples: usize = if cfg.sample_rate == 16_000 { 512 } else { 256 };
        let context_size: usize = if cfg.sample_rate == 16_000 { 64 } else { 32 };

        let state = ArrayD::<f32>::zeros([2, 1, 128].as_slice());
        let context = Array1::<f32>::zeros(context_size);
        let sample_rate_tensor =
            Array::from_shape_vec([1], vec![cfg.sample_rate as i64]).unwrap();

        info!(
            target: "vad_silero",
            sample_rate = cfg.sample_rate,
            frame_samples,
            context_size,
            threshold = cfg.threshold,
            num_threads = cfg.num_threads,
            "✅ Silero VAD ready (v6.2.1 ONNX bundled, ~2.22 MiB)"
        );

        Ok(Self {
            inner: Arc::new(Mutex::new(SileroState {
                session,
                state,
                context,
                sample_rate_tensor,
                buffer: Vec::with_capacity(frame_samples * 2),
                last_score: 0.0,
            })),
            threshold: cfg.threshold,
            frame_samples,
            context_size,
        })
    }

    /// Reset LSTM state + context tail. Call between unrelated audio sessions
    /// (e.g. when reusing one VAD across multiple `NexusSession`s).
    pub fn reset(&self) {
        let mut state = self.inner.lock().expect("silero session mutex poisoned");
        state.state = ArrayD::<f32>::zeros([2, 1, 128].as_slice());
        state.context = Array1::<f32>::zeros(self.context_size);
        state.buffer.clear();
        state.last_score = 0.0;
    }
}

#[async_trait]
impl VoiceActivation for SileroVad {
    async fn is_speech(&self, chunk: &[f32]) -> bool {
        if chunk.is_empty() {
            return false;
        }

        let mut state = self.inner.lock().expect("silero session mutex poisoned");
        state.buffer.extend_from_slice(chunk);

        // Drain as many `frame_samples`-sized frames as we have. Inference is
        // ~189 µs/frame — short enough to run inline from an async fn without
        // `spawn_blocking`.
        while state.buffer.len() >= self.frame_samples {
            // Build input = context || frame
            let mut input = Vec::with_capacity(self.context_size + self.frame_samples);
            input.extend_from_slice(state.context.as_slice().unwrap());
            input.extend_from_slice(&state.buffer[..self.frame_samples]);

            let input_array = Array2::<f32>::from_shape_vec((1, input.len()), input)
                .expect("input shape mismatch");

            // Clone state (256 f32s = 1 KiB — cheaper than the `take` dance).
            let state_clone = state.state.clone();
            let sr_clone = state.sample_rate_tensor.clone();

            let input_value = Value::from_array(input_array).expect("input → Value failed");
            let state_value = Value::from_array(state_clone).expect("state → Value failed");
            let sr_value    = Value::from_array(sr_clone).expect("sr → Value failed");

            let inputs: Vec<(&str, SessionInputValue)> = vec![
                ("input", input_value.view().into()),
                ("state", state_value.view().into()),
                ("sr",    sr_value.view().into()),
            ];

            // Extract everything we need from `outputs` into owned data, then
            // drop `outputs` so we can mutate other fields of `state`. (The
            // outputs map borrows from `state.session`.)
            let (new_state, new_prob): (Option<ArrayD<f32>>, Option<f32>) = {
                let outputs = match state.session.run(inputs) {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::error!(target: "vad_silero", error = %e, "Silero inference failed");
                        return false;
                    }
                };

                let new_state = outputs["stateN"]
                    .try_extract_tensor::<f32>()
                    .ok()
                    .and_then(|(shape, data)| {
                        let shape_usize: Vec<usize> =
                            shape.iter().map(|&d| d as usize).collect();
                        ArrayD::from_shape_vec(shape_usize.as_slice(), data.to_vec()).ok()
                    });

                let new_prob = outputs["output"]
                    .try_extract_tensor::<f32>()
                    .ok()
                    .and_then(|(_, data)| data.first().copied());

                (new_state, new_prob)
            };

            if let Some(s) = new_state {
                state.state = s;
            }
            if let Some(p) = new_prob {
                state.last_score = p;
            }

            // Update context tail = last `context_size` samples of the
            // just-processed frame.
            let tail_start = self.frame_samples - self.context_size;
            state.context = Array1::from_iter(
                state.buffer[tail_start..self.frame_samples].iter().copied(),
            );

            state.buffer.drain(..self.frame_samples);
        }

        state.last_score >= self.threshold
    }
}

