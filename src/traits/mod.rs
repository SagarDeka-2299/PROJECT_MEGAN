//! # `traits` — the backend contracts
//!
//! One interface per task; the pipeline never sees a concrete provider.
//!
//! | Trait | Task | Stage | Stub |
//! |---|---|---|---|
//! | [`VoiceActivation`] | voice activity (embedded model) | pulse | `EnergyVad` |
//! | [`SpeechDecoder`] | speech → text | scribe | `EchoStt` |
//! | [`TurnJudge`] | end of turn + filler (system 1) | scribe | — (optional) |
//! | [`ThinkingEngine`] | reply generation (system 2) | oracle | `EchoLlm` |
//! | [`SpeechSynth`] | text → speech | chorus | `SineSynth` |
//! | [`Embedder`] | text → vector (semantic cache) | oracle | `BagOfWords` |
//! | [`AnswerCheck`] | cached answer: as-is or as context (system 1) | oracle | — (optional) |

pub mod answer_check;
pub mod embedder;
pub mod speech_decoder;
pub mod speech_synth;
pub mod thinking_engine;
pub mod turn_judge;
pub mod voice_activation;

pub use answer_check::AnswerCheck;
pub use embedder::{BagOfWords, Embedder};
pub use speech_decoder::{EchoStt, SpeechDecoder};
pub use speech_synth::{audio_tags, tag_guide, SineSynth, SpeechSynth, TagKind, Voiced, Word};
pub use thinking_engine::{ChatMessage, ChatPrompt, EchoLlm, Role, ThinkingEngine, TokenStream};
pub use turn_judge::{TurnJudge, TurnVerdict};
pub use voice_activation::{EnergyVad, VoiceActivation};
