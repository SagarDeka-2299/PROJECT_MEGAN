//! # `asr-whisper` — Whisper ASR Adapter (whisper.cpp / GGML)
//!
//! Implements [`vesper::traits::SpeechDecoder`] using
//! [whisper-rs](https://crates.io/crates/whisper-rs), which wraps
//! [whisper.cpp](https://github.com/ggerganov/whisper.cpp).
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use std::path::PathBuf;
//! use asr_whisper::{WhisperAsr, WhisperBackendConfig};
//!
//! # fn main() -> anyhow::Result<()> {
//! let asr = Arc::new(WhisperAsr::new(&WhisperBackendConfig {
//!     model:       PathBuf::from("models/whisper/ggml-small.bin"),
//!     num_threads: 2,
//!     language:    Some("hi".to_string()),  // Hindi
//!     translate:   false,
//! })?);
//! # let _: Arc<dyn vesper::traits::SpeechDecoder> = asr;
//! # Ok(()) }
//! ```

mod config;
mod engine;

pub use config::WhisperBackendConfig;
pub use engine::WhisperAsr;
