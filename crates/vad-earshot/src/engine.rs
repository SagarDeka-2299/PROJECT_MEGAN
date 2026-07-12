//! Earshot engine — implements [`VoiceActivation`] over `earshot::Detector`.
//!
//! Earshot's contract is **exactly 256 samples (16 ms) @ 16 kHz** per inference
//! call. The VESPER pipeline feeds chunks of `Spec::vad_chunk_duration_ms`
//! (default 30 ms = 480 samples), so this engine internally accumulates incoming
//! samples and drains 256-sample frames from the head. The latest frame score
//! determines the returned `is_speech` decision.
//!
//! This trade-off (small internal buffer, latest-score wins) keeps the
//! `VoiceActivation` trait surface clean ("any chunk size works") without
//! introducing a separate chunk-size negotiation between pipeline stages.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use earshot::Detector;
use tracing::info;

use vesper::traits::VoiceActivation;

use crate::config::EarshotBackendConfig;

/// Frame size required by `earshot::Detector::predict_*` — see
/// https://github.com/pykeio/earshot README.
const FRAME_SAMPLES: usize = 256;

/// Earshot VAD backend.
///
/// `earshot::Detector` requires `&mut self` to advance its internal RNN state,
/// so we wrap state in a `Mutex` to support `Arc<dyn VoiceActivation>` sharing
/// across multiple `NexusSession`s. Per-call work is ~12 µs (no allocation, no
/// FFI), so contention is effectively zero in practice. Heavy concurrent
/// workloads can still construct one `EarshotVad` per session.
pub struct EarshotVad {
    inner: Arc<Mutex<EarshotState>>,
    threshold: f32,
}

struct EarshotState {
    detector: Detector,
    /// Sample accumulator — drained 256 at a time.
    buffer: Vec<f32>,
    /// Last inference result; returned until enough samples accumulate for
    /// the next frame.
    last_score: f32,
}

impl EarshotVad {
    /// Construct from an [`EarshotBackendConfig`].
    pub fn new(cfg: &EarshotBackendConfig) -> anyhow::Result<Self> {
        info!(
            target: "vad_earshot",
            threshold = cfg.threshold,
            "✅ Earshot VAD ready (pure Rust, 75 KiB weights, 256-sample frames @ 16 kHz)"
        );
        Ok(Self {
            inner: Arc::new(Mutex::new(EarshotState {
                detector: Detector::default(),
                buffer: Vec::with_capacity(FRAME_SAMPLES * 2),
                last_score: 0.0,
            })),
            threshold: cfg.threshold,
        })
    }
}

#[async_trait]
impl VoiceActivation for EarshotVad {
    async fn is_speech(&self, chunk: &[f32]) -> bool {
        if chunk.is_empty() {
            return false;
        }

        let mut state = self.inner.lock().expect("earshot detector mutex poisoned");
        state.buffer.extend_from_slice(chunk);

        // Drain as many 256-sample frames as we have. Earshot inference is
        // ~12 µs/frame — well below the Tokio politeness threshold, so we
        // run inline rather than incurring `spawn_blocking` overhead.
        while state.buffer.len() >= FRAME_SAMPLES {
            let mut frame = [0f32; FRAME_SAMPLES];
            frame.copy_from_slice(&state.buffer[..FRAME_SAMPLES]);
            state.last_score = state.detector.predict_f32(&frame);
            state.buffer.drain(..FRAME_SAMPLES);
        }

        state.last_score >= self.threshold
    }
}
