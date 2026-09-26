//! # `asr-whisper` — Whisper ASR Adapter (whisper.cpp / GGML)
//!
//! Implements [`vesper::traits::SpeechDecoder`] using
//! [whisper-rs](https://crates.io/crates/whisper-rs), which wraps
//! [whisper.cpp](https://github.com/ggerganov/whisper.cpp). The Whisper-small
//! weights are fetched at build time into the shared models dir and loaded
//! from disk.
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use asr_whisper::{WhisperAsr, WhisperBackendConfig};
//!
//! # fn main() -> anyhow::Result<()> {
//! let asr = Arc::new(WhisperAsr::new(&WhisperBackendConfig {
//!     language: Some("hi".to_string()), // Hindi; model = build-provisioned
//!     ..Default::default()
//! })?);
//! # let _: Arc<dyn vesper::traits::SpeechDecoder> = asr;
//! # Ok(()) }
//! ```

mod config;
mod engine;

pub use config::WhisperBackendConfig;
pub use engine::WhisperAsr;
