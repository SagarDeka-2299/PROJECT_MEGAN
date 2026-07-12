//! # tts-supertonic
//!
//! Plug-and-play TTS adapter for [`vesper`]'s [`SpeechSynth`] trait,
//! powered by Supertone's [Supertonic 3] ONNX models running entirely on CPU.
//!
//! ## Threading model
//!
//! The four ONNX sessions (`duration_predictor`, `text_encoder`,
//! `vector_estimator`, `vocoder`) live on a single dedicated OS thread named
//! `supertonic-tts`. The async [`SpeechSynth::synthesize`] call hands each
//! request to that worker over a tokio mpsc and awaits a oneshot reply, so
//! Tokio runtime threads are never blocked by ONNX inference.
//!
//! ## Quick start
//!
//! ```no_run
//! use std::sync::Arc;
//! use tts_supertonic::{SupertonicConfig, SupertonicSynth};
//! use vesper::traits::SpeechSynth;
//!
//! # async fn run() -> anyhow::Result<()> {
//! let cfg = SupertonicConfig::new(
//!     "./supertonic-3/onnx".into(),
//!     "./supertonic-3/voice_styles/M1.json".into(),
//! );
//! let synth: Arc<dyn SpeechSynth> = Arc::new(SupertonicSynth::spawn(cfg)?);
//! let samples = synth.synthesize("Hello, world.").await?;
//! # Ok(()) }
//! ```
//!
//! [Supertonic 3]: https://github.com/supertone-inc/supertonic
//! [`SpeechSynth`]: vesper::traits::SpeechSynth

mod config;
mod embedded;
mod engine;
mod helper;
mod resample;
mod voice;

pub use config::SupertonicConfig;
pub use embedded::{default_voice_style_path, extract as extract_embedded, preset_names};
pub use engine::SupertonicSynth;
pub use voice::VoiceSelection;
