//! # `vad-silero` — Silero VAD Adapter
//!
//! Implements [`vesper::traits::VoiceActivation`] over `ort` against
//! the Silero v6.2.1 ONNX model (~2.22 MiB, vendored in-repo, copied to the
//! shared models dir at build time and loaded from disk at runtime).
//!
//! Supports 8 kHz and 16 kHz audio; 16 kHz is the default.
//!
//! ## Runtime
//! Uses the ONNX Runtime the composition root provides (`vesper-cli` sets
//! `ORT_DYLIB_PATH` before any session is created).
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
