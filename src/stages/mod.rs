//! # `stages` — The Nine-Stage Cascade Pipeline
//!
//! Each module is one stage (or tightly coupled pair of stages) in the voice pipeline.
//! Every stage is an `async fn ..._loop(...)` that runs as a dedicated `tokio::spawn` task.
//!
//! ## Pipeline Overview
//! ```text
//! [Client]                              [Server — VESPER]
//! Microphone
//!    │ i16 PCM bytes (arbitrary size)
//!    ▼
//! ┌──────────────────┐
//! │  frame        │  Stage 0: normalise chunk sizes
//! └────────┬─────────┘
//!          │ fixed-size i16 byte chunks
//!          ▼
//! ┌──────────────────┐    ┌──────────────────────────┐
//! │ pulse  │───►│ halt.barge_in │  Stage 1+2: VAD + silence timer
//! └────────┬─────────┘    └──────────────────────────┘
//!          │ f32 speech segments
//!          ▼
//! ┌──────────────────┐  ┌────────────────────────────┐
//! │   scribe     │──►  gate_asr_tx (watch)       │  Stage 3+4: ASR
//! └────────┬─────────┘  └────────────────────────────┘
//!          │ String query
//!          ▼
//! ┌──────────────────┐
//! │  verdict   │  Stage 5: AND gate (ASR done ∧ timer done)
//! └────────┬─────────┘
//!          │ brain_notify (Notify)
//!          ▼
//! ┌──────────────────┐
//! │  oracle       │  Stage 7: LLM token streaming + Clause sentences
//! └────────┬─────────┘
//!          │ String sentences
//!          ▼
//! ┌──────────────────┐
//! │  chorus      │  Stage 8: TTS synthesis + resampling
//! └────────┬─────────┘
//!          │ i16 PCM bytes (bounded jitter buffer)
//!          ▼
//! ┌──────────────────┐
//! │  echo       │  Stage 9: forward to client / output sink
//! └──────────────────┘
//!          │
//!    [Speaker / Client WS]
//! ```
//!
//! (Stage 6 — `memory` module — is a dedicated async actor accessed via `EngramHandle`)

pub mod oracle;
pub mod pulse;
pub mod frame;
pub mod scribe;
pub mod verdict;
pub mod echo;
pub mod chorus;
