//! # `memory` — Engram: Multi-Modal Context Memory
//!
//! The memory subsystem is not a simple chat-history buffer — it is a
//! **multi-modal context-engineering machine** that assembles structured prompts
//! from diverse input streams and arranges them in a particular layout within
//! the context window. Each session owns one isolated [`Engram`] actor.
//!
//! ## Architecture
//!
//! ```text
//!  Pipeline Stages                    Engram Actor
//!  ───────────────                    ─────────────────
//!  Scribe (ASR)  ──UserTranscript──►
//!  Oracle (LLM)  ──AssistantText──►   per-modality
//!  Oracle        ──UnspokenThought──►  ring buffers
//!  Pulse   ──UserAudioMeta──►         │
//!  Chorus        ──AssistantAudio──►   ContextQuery
//!  [future] tone    ──EmotionalCtx──►  ──►  extract  ──► ContextPayload
//!  [future] ambient ──AmbientSound──►         │               │
//!                                        PerfectRecall    render()
//!                                        (graph/vector,       │
//!                                         VoidRecall stub) LLM prompt
//! ```
//!
//! ## Module Map
//!
//! | Module | VESPER Name | Purpose |
//! |---|---|---|
//! | [`modality`] | `NeuralImpression` | One type per input modality |
//! | [`modality_buffer`] | `ModalityBuffer` | Generic timestamped ring buffer |
//! | [`context_query`] | `ContextQuery` | Declarative extraction descriptor |
//! | [`context_payload`] | `ContextPayload` | Assembled prompt with `render()` |
//! | [`checkpoint`] | `PerfectRecall` trait | Pluggable graph/vector DB hook |
//! | [`config`] | `EngramConfig` | Buffer capacities and defaults |
//! | [`memory_node`] | `EngramHandle` | The public API to the actor |

pub mod blocks;
pub mod budget;
pub mod checkpoint;
pub mod compose;
pub mod config;
pub mod context_payload;
pub mod context_query;
pub mod directive;
pub mod memory_node;
pub mod modality;
pub mod modality_buffer;
pub mod store;
pub mod summary;
pub mod tools;
pub mod world_model;

// ── Ergonomic re-exports ──────────────────────────────────────────────────────

pub use blocks::{MemoryBlock, MemoryBlocks};
pub use budget::{HeuristicCounter, TokenCounter};
pub use compose::{compose, ComposeRequest};
pub use checkpoint::{void_recall, MemoryImprint, PerfectRecall, VoidRecall};
pub use directive::{Constitution, DirectiveStack, Mode, RoleDirective};
pub use store::{ArchivalStore, InMemoryArchival, InMemoryRecall, MemoryId, RecallStore, StoredTurn};
pub use summary::{ConcatSummarizer, LlmSummarizer, Summarizer};
pub use tools::{render_tool_view, MemoryToolGroup, ToolDescriptor, ToolView};
pub use world_model::{NullWorldModel, WorldModelProvider};
pub use config::EngramConfig;
pub use context_payload::ContextPayload;
pub use context_query::{ContextLayout, ContextQuery, ContextSection};
pub use memory_node::{EngramHandle, EngramMsg};
pub use modality::NeuralImpression;
