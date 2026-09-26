//! # `memory` — Engram: the conversation context engine
//!
//! | Module | Purpose |
//! |---|---|
//! | [`engram`] | the per-session actor + [`EngramHandle`] (commit turns, compose prompts) |
//! | [`compose`] | token-budgeted [`ChatPrompt`](crate::traits::ChatPrompt) assembly |
//! | [`summary`] | LLM rolling-summary compaction |
//! | [`recall`] | verbatim store of compacted turns, keyword-searched per compose |
//! | [`directive`] | the immutable charter + voice output contract |
//! | [`config`] | [`EngramConfig`] |

pub mod compose;
pub mod config;
pub mod directive;
pub mod engram;
pub mod recall;
pub mod summary;

pub use config::EngramConfig;
pub use directive::Constitution;
pub use engram::{EngramHandle, TurnRecord};
pub use summary::{LlmSummarizer, Summarizer};
