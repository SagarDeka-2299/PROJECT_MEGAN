//! # tts-kokoro
//!
//! [`SpeechSynth`](vesper::traits::SpeechSynth) adapter powered by Kokoro-82M
//! ONNX (StyleTTS 2 + ISTFTNet) via the upstream
//! [`kokoros`](https://github.com/lucasjinreal/Kokoros) crate. Weights are
//! fetched at build time into the shared models dir and loaded from disk; a
//! dedicated OS thread owns the ONNX session. Output is native 24 kHz — the
//! core resamples.
//!
//! ```no_run
//! use tts_kokoro::{KokoroConfig, KokoroSynth};
//! # fn run() -> anyhow::Result<()> {
//! let synth = KokoroSynth::spawn(KokoroConfig::default())?;
//! # Ok(()) }
//! ```

mod config;
mod engine;

pub use config::KokoroConfig;
pub use engine::KokoroSynth;
