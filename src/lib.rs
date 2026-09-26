//! # `vesper` — VESPER voice-agent orchestrator
//!
//! **VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**
//! A real-time, full-duplex voice agent as a supervised cascade of Tokio
//! stages. Each conversation is one [`NexusSession`].
//!
//! ## Layers
//! ```text
//!  composition root (vesper-cli)   picks backends, owns devices + UI
//!          │  Backends / Spec / EngramConfig
//!  ┌───────▼──────────────────────────────────────────────────────────┐
//!  │ session   NexusSession::awaken → supervised stages + SessionIo    │
//!  │ stages    frame ▸ pulse ▸ scribe ▸ verdict ▸ oracle ▸ chorus ▸ echo│
//!  │ resilience deadlines · retries · provider failover                │
//!  │ memory    Engram (compose ChatPrompt, heard-prefix turns, summary)│
//!  │ interrupt Halt (barge-in epoch, kill switch) · events · audio     │
//!  └───────▲──────────────────────────────────────────────────────────┘
//!          │  traits (VoiceActivation, SpeechDecoder, ThinkingEngine, …)
//!  backend crates (whisper, gemma, supertonic, silero, deepgram, …)
//! ```
//!
//! ## Quick start
//! ```rust,no_run
//! use std::sync::Arc;
//! use vesper::{memory::{EngramConfig, EngramHandle}, session::{Backends, NexusSession}, traits::*, Spec};
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let llm: Arc<dyn ThinkingEngine> = Arc::new(EchoLlm);
//!     let memory = EngramHandle::spawn(EngramConfig::default(), llm.clone())?;
//!     let backends = Backends {
//!         vad: Arc::new(EnergyVad::default()),
//!         stt: vec![Arc::new(EchoStt)],
//!         llm: vec![llm],
//!         tts: vec![Arc::new(SineSynth::default())],
//!         audio_eou: None,
//!         text_eou: None,
//!     };
//!     let (session, mut io) = NexusSession::awaken(Spec::default(), backends, memory)?;
//!     io.input_tx.send(vec![0u8; 640]).await?;          // mic PCM in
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
pub mod error;
pub mod events;
pub mod interrupt;
pub mod memory;
pub mod model_path;
mod resilience;
pub mod session;
mod stages;
pub mod traits;

pub use config::Spec;
pub use error::{Fault, VesperResult};
pub use events::{GatePath, Phase, SessionEvent, SessionEventRx};
pub use session::{Backends, NexusSession, SessionIo};
