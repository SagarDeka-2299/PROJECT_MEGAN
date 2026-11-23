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
//! | [`VectorStore`] | vectors by collection (semantic cache, fillers) | oracle | `MemoryStore` |
//! | [`FillerBank`] | is this sound one of the user's fillers? | pulse, scribe | — (optional) |

pub mod answer_check;
pub mod embedder;
pub mod filler_bank;
pub mod speech_decoder;
pub mod speech_synth;
pub mod thinking_engine;
pub mod turn_judge;
pub mod vector_store;
pub mod voice_activation;

pub use answer_check::{AnswerCheck, Resume};
pub use embedder::{BagOfWords, Embedder};
pub use filler_bank::{same_words, FillerBank, FillerMatch};
pub use speech_decoder::{EchoStt, SpeechDecoder};
pub use speech_synth::{audio_tags, tag_guide, LiveSpeech, SineSynth, SpeechSynth, TagKind, Voiced, Word};
pub use thinking_engine::{tools_guide, ChatMessage, ChatPrompt, EchoLlm, LocalTools, McpServer, Role, ThinkingEngine, TokenStream, ToolOutcome, ToolRunner, ToolSpec};
pub use turn_judge::{JudgePrompts, OptionGuide, TurnJudge, TurnVerdict};
pub use vector_store::{cosine, Hit, MemoryStore, VectorStore};
pub use voice_activation::{EnergyVad, TrackAudio, VoiceActivation};
