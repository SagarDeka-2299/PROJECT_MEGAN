//! # `vesper` — VESPER voice-agent orchestrator
//!
//! **VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**
//! A real-time, full-duplex voice agent as a supervised cascade of Tokio
//! stages. Each conversation is one [`NexusSession`].
//!
//! ## Layers
//! ```text
//!  composition root (vesper-cli)   picks backends, owns devices + UI
//!          │  Backends / Spec / ContextConfig
//!  ┌───────▼──────────────────────────────────────────────────────────┐
//!  │ session   NexusSession::awaken → supervised stages + SessionIo    │
//!  │ stages    frame ▸ pulse ▸ scribe ▸ oracle ▸ chorus ▸ echo          │
//!  │ resilience deadlines · retries · provider failover                │
//!  │ context   ContextEngine (sources → ChatPrompt, heard turns, summary)│
//!  │ interrupt Halt (barge-in epoch, kill switch) · events · audio     │
//!  │ observe   Observer: events → Snapshot, fanned out (TUI, WebSocket) │
//!  └───────▲──────────────────────────────────────────────────────────┘
//!          │  traits (VoiceActivation, SpeechDecoder, TurnJudge, ThinkingEngine, SpeechSynth)
//!  backends: vad-silero (embedded) · openai-compat (STT, turn judge, LLM, TTS over HTTP)
//! ```
//!
//! ## Quick start
//! ```rust,no_run
//! use std::sync::Arc;
//! use vesper::{context::{ContextConfig, ContextEngine}, session::{Backends, NexusSession}, traits::*, Spec};
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let llm: Arc<dyn ThinkingEngine> = Arc::new(EchoLlm);
//!     let context = ContextEngine::spawn(ContextConfig::default(), llm.clone())?;
//!     let backends = Backends {
//!         vad: Arc::new(EnergyVad::default()),
//!         stt: vec![Arc::new(EchoStt)],
//!         llm: vec![llm],
//!         tts: vec![Arc::new(SineSynth::default())],
//!         turn_judge: None,
//!         embedder: None,
//!         answer_check: None,
//!         store: None,
//!         fillers: None,
//!     };
//!     let (session, mut io) = NexusSession::awaken(Spec::default(), backends, context)?;
//!     io.input_tx.send(vec![0u8; 640])?;                // mic PCM in (never waits)
//!     while let Some(pcm) = io.output_rx.recv().await {  // speaker PCM out
//!         let _ = pcm;
//!         break;
//!     }
//!     session.decommission().await;
//!     Ok(())
//! }
//! ```

pub mod audio;
pub mod config;
pub mod control;
pub mod error;
pub mod events;
pub mod interrupt;
pub mod context;
pub mod conversation;
pub mod expr;
pub mod template;
pub mod media;
pub mod model_path;
pub mod observe;
mod resilience;
pub mod session;
mod stages;
pub mod trace;
pub mod traits;

pub use config::Spec;
pub use error::{Fault, VesperResult};
pub use events::{CacheRoute, GatePath, Phase, SessionEvent, SessionEventRx};
pub use observe::{Observer, Snapshot, Stamped};
pub use session::{Backends, Director, Insert, InsertKind, NexusSession, SessionIo};
