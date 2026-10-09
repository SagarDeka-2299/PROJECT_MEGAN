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

        let model_path = vesper::resolve_model!(SILERO_FILE, None)?;
        // No spinning: idle ORT threads busy-wait for the next run by default,
        // stealing the cores the audio tasks need (heard as breaking playback).
        let session = Session::builder()?
            .with_intra_threads(cfg.num_threads.max(1) as usize)?
            .with_intra_op_spinning(false)?
            .with_inter_op_spinning(false)?
            .commit_from_file(&model_path)?;

        let frame_samples: usize = if cfg.sample_rate == 16_000 { 512 } else { 256 };
        let context_size: usize = if cfg.sample_rate == 16_000 { 64 } else { 32 };

        let state = ArrayD::<f32>::zeros([2, 1, 128].as_slice());
        let context = Array1::<f32>::zeros(context_size);
        let sample_rate_tensor =
            Array::from_shape_vec([1], vec![cfg.sample_rate as i64])?;

        info!(
            target: "vad_silero",
            sample_rate = cfg.sample_rate,
            frame_samples,
            context_size,
            threshold = cfg.threshold,
            num_threads = cfg.num_threads,
            "✅ Silero VAD ready (v6.2.1 ONNX bundled, ~2.22 MiB)"
        );

        let vad = Self {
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
        };
        // The first run is the slow one: done now, not on the call's first frame.
        {
            let mut state = vad.inner.lock().unwrap_or_else(|p| p.into_inner());
            state.buffer.resize(frame_samples, 0.0);
            state.infer(frame_samples, context_size)?;
        }
        vad.reset();
        Ok(vad)
    }

    /// Reset LSTM state + context tail. Call between unrelated audio sessions
    /// (e.g. when reusing one VAD across multiple `NexusSession`s).
    pub fn reset(&self) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.state = ArrayD::<f32>::zeros([2, 1, 128].as_slice());
        state.context = Array1::<f32>::zeros(self.context_size);
        state.buffer.clear();
        state.last_score = 0.0;
    }
}

impl SileroState {
    /// Run one `context || frame` inference, updating the LSTM state + score.
    fn infer(&mut self, frame_samples: usize, context_size: usize) -> anyhow::Result<()> {
        let mut input = Vec::with_capacity(context_size + frame_samples);
        input.extend(self.context.iter().copied());
        input.extend_from_slice(&self.buffer[..frame_samples]);

        let input = Value::from_array(Array2::<f32>::from_shape_vec((1, input.len()), input)?)?;
        let state = Value::from_array(self.state.clone())?;
        let sr = Value::from_array(self.sample_rate_tensor.clone())?;
        let inputs: Vec<(&str, SessionInputValue)> =
            vec![("input", input.view().into()), ("state", state.view().into()), ("sr", sr.view().into())];

        let outputs = self.session.run(inputs)?;
        let (shape, data) = outputs["stateN"].try_extract_tensor::<f32>()?;
        let shape: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        let next_state = ArrayD::from_shape_vec(shape.as_slice(), data.to_vec())?;
        let (_, prob) = outputs["output"].try_extract_tensor::<f32>()?;
        let prob = *prob.first().ok_or_else(|| anyhow::anyhow!("Silero returned no score"))?;
        drop(outputs);

        self.state = next_state;
        self.last_score = prob;
        self.context = Array1::from_iter(self.buffer[frame_samples - context_size..frame_samples].iter().copied());
        Ok(())
    }
}

#[async_trait]
impl VoiceActivation for SileroVad {
    async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.buffer.extend_from_slice(chunk);
        // ~190 µs/frame: cheap enough to run inline, no `spawn_blocking`.
        while state.buffer.len() >= self.frame_samples {
            let result = state.infer(self.frame_samples, self.context_size);
            // Always consume the frame, so a bad frame can't be retried forever.
            state.buffer.drain(..self.frame_samples);
            result?;
        }
        Ok(state.last_score >= self.threshold)
    }
}
