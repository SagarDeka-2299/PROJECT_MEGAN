//! # `asr-sensevoice` — SenseVoice ASR Adapter
//!
//! Implements [`vesper::traits::SpeechDecoder`] using SenseVoice-Small
//! via the [`sherpa-rs`] (k2-fsa sherpa-onnx) bindings.
//!
//! The single VAD-segmented utterance the VESPER pipeline hands to ASR is
//! exactly the shape SenseVoice expects: a `&[f32]` of mono 16 kHz samples,
//! ≤ 30 s, normalised to ±1.0.
//!
//! ## Usage
//! ```no_run
//! use std::sync::Arc;
//! use std::path::PathBuf;
//! use asr_sensevoice::{SenseVoiceAsr, SenseVoiceBackendConfig};
//!
//! # fn main() -> anyhow::Result<()> {
//! let asr = Arc::new(SenseVoiceAsr::new(&SenseVoiceBackendConfig {
//!     model:       PathBuf::from("models/sensevoice/model.int8.onnx"),
//!     tokens:      PathBuf::from("models/sensevoice/tokens.txt"),
//!     num_threads: 2,
//!     language:    "auto".to_string(),
//!     use_itn:     true,
//! })?);
//! # let _: Arc<dyn vesper::traits::SpeechDecoder> = asr;
//! # Ok(()) }
//! ```

mod config;
mod engine;

pub use config::SenseVoiceBackendConfig;
pub use engine::SenseVoiceAsr;
