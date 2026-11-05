//! # `context` — the context engine
//!
//! Builds every prompt the LLMs see and remembers the conversation.
//!
//! | Module | Purpose |
//! |---|---|
//! | [`engine`] | the per-session actor + [`ContextEngine`] handle (commit, compose, history) |
//! | [`source`] | [`ContextSource`] — pluggable system sections (charter, prompts, summary, recall, …) |
//! | [`assemble`] | token-budgeted [`ChatPrompt`](crate::traits::ChatPrompt) assembly |
//! | [`summary`] | LLM rolling-summary compaction of the oldest turns |
//! | [`recall`] | verbatim store of compacted turns, keyword-searched per compose |
//! | [`charter`] | the immutable charter + voice output contract |
//! | [`semantic`] | [`SemanticCache`] — answers looked up by meaning, filled by an external brain |
//! | [`config`] | [`ContextConfig`] |

pub mod assemble;
pub mod charter;
pub mod config;
pub mod engine;
pub mod recall;
pub mod semantic;
pub mod source;
pub mod summary;

pub use config::{ContextConfig, PromptVariable};
pub use engine::{ContextEngine, TurnRecord};
pub use semantic::{Hit, SemanticCache};
pub use source::{ContextSource, ContextView};
pub use summary::{LlmSummarizer, Summarizer};
