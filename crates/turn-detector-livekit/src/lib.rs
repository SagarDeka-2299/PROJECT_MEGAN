//! # `turn-detector-livekit` — Text End-of-Turn Detector
//!
//! Implements [`vesper::traits::TextTurnDetector`] using the
//! `livekit/turn-detector` ONNX model (Qwen2.5-0.5B-Instruct distilled,
//! ~100 M params, 396 MB int8 ONNX, ~50–160 ms CPU latency).
//!
//! The model consumes the last few turns of the conversation, formatted with
//! Qwen's chat template (with the trailing `<|im_end|>` of the user turn
//! omitted), and returns the next-token probability for `<|im_end|>` — i.e.
//! how likely it is that the user has finished their turn.
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use std::path::PathBuf;
//! use turn_detector_livekit::{LiveKitTurn, LiveKitTurnConfig};
//!
//! # fn main() -> anyhow::Result<()> {
//! let det = Arc::new(LiveKitTurn::new(&LiveKitTurnConfig {
//!     model:          PathBuf::from("models/livekit-turn-detector/model_q8.onnx"),
//!     tokenizer:      PathBuf::from("models/livekit-turn-detector/tokenizer.json"),
//!     languages_json: PathBuf::from("models/livekit-turn-detector/languages.json"),
//!     num_threads:    1,
//! })?);
//! # let _: Arc<dyn vesper::traits::TextTurnDetector> = det;
//! # Ok(()) }
//! ```

mod config;
mod engine;
mod languages;
mod preprocess;

pub use config::LiveKitTurnConfig;
pub use engine::LiveKitTurn;
