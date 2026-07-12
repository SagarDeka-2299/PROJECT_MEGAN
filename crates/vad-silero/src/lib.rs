//! # `vad-silero` — Silero VAD Adapter
//!
//! Implements [`vesper::traits::VoiceActivation`] over `ort` against
//! the bundled Silero v6.2.1 ONNX model (~2.22 MiB, `include_bytes!`d into
//! this crate's binary).
//!
//! Supports 8 kHz and 16 kHz audio; 16 kHz is the default.
//!
//! ## Runtime
//! Requires a dynamically-loaded ONNX Runtime. Set `ORT_DYLIB_PATH` to the
//! `libonnxruntime.{dylib,so,dll}` you want to use — same convention as the
//! other ORT-based crates in this workspace
//! (`crates/turn-detector-smart-v3`, `crates/tts-supertonic`).
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use vad_silero::{SileroVad, SileroBackendConfig};
//!
//! # fn main() -> anyhow::Result<()> {
//! let vad = Arc::new(SileroVad::new(&SileroBackendConfig {
//!     threshold:   0.5,
//!     sample_rate: 16_000,
//!     num_threads: 1,
//! })?);
//! # let _: Arc<dyn vesper::traits::VoiceActivation> = vad;
//! # Ok(()) }
//! ```

mod config;
mod engine;

pub use config::SileroBackendConfig;
pub use engine::SileroVad;
