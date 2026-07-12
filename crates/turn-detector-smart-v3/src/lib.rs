//! # `turn-detector-smart-v3` — Audio End-of-Turn Detector
//!
//! Implements [`vesper::traits::AudioTurnDetector`] using the
//! `pipecat-ai/smart-turn-v3` ONNX model (Whisper-tiny encoder + linear head,
//! ≈8 M params, 8 MB int8 ONNX, ~10–60 ms CPU latency).
//!
//! The model consumes mono 16 kHz f32 audio of up to 8 seconds and returns a
//! single probability that the speaker has ended their turn.
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use std::path::PathBuf;
//! use turn_detector_smart_v3::{SmartTurnV3, SmartTurnV3Config};
//!
//! # fn main() -> anyhow::Result<()> {
//! let det = Arc::new(SmartTurnV3::new(&SmartTurnV3Config {
//!     model:       PathBuf::from("models/smart-turn-v3/smart-turn-v3.int8.onnx"),
//!     num_threads: 1,
//! })?);
//! # let _: Arc<dyn vesper::traits::AudioTurnDetector> = det;
//! # Ok(()) }
//! ```

mod config;
mod engine;
mod mel;

pub use config::SmartTurnV3Config;
pub use engine::SmartTurnV3;
