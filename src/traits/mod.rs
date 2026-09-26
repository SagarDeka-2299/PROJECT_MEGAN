//! # `traits` — Injectable AI Backend Interfaces
//!
//! All four AI inference stages are expressed as async traits.
//! This makes the pipeline fully decoupled from any specific model or
//! inference server — swap in Triton gRPC, REST APIs, or local ONNX
//! without touching the pipeline stages.
//!
//! | Trait                | Stage                  | Stub              |
//! |----------------------|------------------------|-------------------|
//! | [`VoiceActivation`]  | VAD (Pulse)   | `EnergyVad`       |
//! | [`SpeechDecoder`]    | ASR (Scribe)        | `EchoStt` |
//! | [`ThinkingEngine`]   | LLM (Oracle)        | `EchoLlm`      |
//! | [`SpeechSynth`]      | TTS (Chorus)        | `SineSynth` |
//!
//! Two optional auxiliary detectors gate the LLM on a *fast path*:
//! | [`AudioTurnDetector`] | runs continuously after VAD on a rolling audio tail |
//! | [`TextTurnDetector`]  | runs after STT on the rolling transcript            |

pub mod speech_decoder;
pub mod speech_synth;
pub mod thinking_engine;
pub mod turn_detector;
pub mod voice_activation;

// Convenient re-exports
pub use speech_decoder::{EchoStt, SpeechDecoder};
pub use speech_synth::{SineSynth, SpeechSynth};
pub use thinking_engine::{ChatMessage, ChatPrompt, EchoLlm, Role, ThinkingEngine, TokenStream};
pub use turn_detector::{AudioTurnDetector, TextTurnDetector};
pub use voice_activation::{EnergyVad, VoiceActivation};
