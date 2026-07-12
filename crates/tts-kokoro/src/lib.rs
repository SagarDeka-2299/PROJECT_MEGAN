//! # tts-kokoro
//!
//! Plug-and-play TTS adapter for [`vesper`]'s [`SpeechSynth`] trait,
//! powered by Kokoro-82M ONNX (StyleTTS 2 + ISTFTNet) via the upstream
//! [`kokoros`](https://github.com/lucasjinreal/Kokoros) crate.
//!
//! Same threading model as [`tts_supertonic`]: a dedicated OS thread named
//! `kokoro-tts` owns the ONNX session; async callers dispatch over a bounded
//! `tokio::mpsc`. Tokio runtime threads are never blocked by inference.
//!
//! ## Quick start
//!
//! ```no_run
//! use std::sync::Arc;
//! use tts_kokoro::{KokoroConfig, KokoroSynth};
//! use vesper::traits::SpeechSynth;
//!
//! # async fn run() -> anyhow::Result<()> {
//! let cfg = KokoroConfig::new(
//!     "./models/kokoro/kokoro-v1.0.onnx".into(),
//!     "./models/kokoro/voices-v1.0.bin".into(),
//! );
//! let synth: Arc<dyn SpeechSynth> = Arc::new(KokoroSynth::spawn(cfg)?);
//! let samples = synth.synthesize("Hello, world.").await?;
//! # Ok(()) }
//! ```
//!
//! [`SpeechSynth`]: vesper::traits::SpeechSynth
//! [`tts_supertonic`]: https://docs.rs/tts-supertonic

mod config;
mod embedded;
mod engine;
mod resample;

pub use config::KokoroConfig;
pub use embedded::extract as extract_embedded;
pub use engine::KokoroSynth;
