//! # `vad-earshot` — Earshot VAD Adapter
//!
//! Implements [`vesper::traits::VoiceActivation`] using the pure-Rust
//! [`earshot`] crate (https://github.com/pykeio/earshot).
//!
//! Earshot bakes a ~75 KiB neural network into the binary — no ONNX Runtime,
//! no model file on disk, no dylib. Inference is ~12 µs per 16 ms frame.
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use vad_earshot::{EarshotVad, EarshotBackendConfig};
//!
//! # fn main() -> anyhow::Result<()> {
//! let vad = Arc::new(EarshotVad::new(&EarshotBackendConfig { threshold: 0.5 })?);
//! # let _: Arc<dyn vesper::traits::VoiceActivation> = vad;
//! # Ok(()) }
//! ```

mod config;
mod engine;

pub use config::EarshotBackendConfig;
pub use engine::EarshotVad;
