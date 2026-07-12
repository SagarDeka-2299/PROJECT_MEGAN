//! # `vesper` — VESPER Voice Agent Orchestrator
//!
//! **VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**
//! A Rust + Tokio implementation of a real-time, full-duplex voice agent built
//! as a dataflow cascade pipeline.
//!
//! Each active voice conversation runs as one [`NexusSession`] — an isolated
//! async Tokio worker containing all 9 pipeline stages.
//!
//! ## Quick Start
//! ```rust,no_run
//! use std::sync::Arc;
//! use vesper::{
//!     config::Spec,
//!     session::NexusSession,
//!     traits::{EnergyVad, EchoStt, SineSynth, EchoLlm},
//! };
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let cfg  = Spec::default();
//!     let vad  = Arc::new(EnergyVad::default());
//!     let asr  = Arc::new(EchoStt);
//!     let tts  = Arc::new(SineSynth::default());
//!     let llm  = Arc::new(EchoLlm);
//!
//!     let mut session = NexusSession::new(cfg, vad, asr, tts, llm);
//!     session.awaken().await?;
//!
//!     // Push PCM audio from microphone
//!     let _ = session.input_tx.send(vec![0u8; 640]).await;
//!
//!     // Receive audio output
//!     tokio::time::sleep(std::time::Duration::from_secs(5)).await;
//!     session.decommission().await;
//!     Ok(())
//! }
//! ```

pub mod audio;
pub mod config;
pub mod error;
pub mod interrupt;
pub mod memory;
pub mod model_path;
pub mod session;
pub mod stages;
pub mod traits;

// Top-level re-exports for ergonomic imports
pub use config::Spec;
pub use error::{Fault, VesperResult};
pub use interrupt::Halt;
pub use memory::memory_node::EngramHandle;
pub use memory::NeuralImpression;
pub use session::{GatePath, NexusSession, SessionEvent, SessionEventRx, SessionEventTx, Phase};
