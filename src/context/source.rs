//! # `context::source` — pluggable context sources
//!
//! Every non-conversation part of a prompt comes from a [`ContextSource`]. The
//! engine asks each source, in order, for its section of the system block; a
//! source that has nothing to say returns `None`. Add your own (user profile,
//! retrieved documents, device state…) with
//! [`ContextEngine::spawn_with`](crate::context::ContextEngine::spawn_with).
//!
//! Built-in order: charter ▸ system prompt ▸ session instruction ▸ *your
//! sources* ▸ rolling summary ▸ recalled excerpts ▸ interruption note.

use std::collections::VecDeque;

use async_trait::async_trait;

use crate::context::charter::{Constitution, TALKING_DIRECTIVE};
use crate::context::config::ContextConfig;
use crate::context::engine::TurnRecord;
use crate::context::recall::Recall;

/// Read-only view of the engine's state handed to every source.
pub struct ContextView<'a> {
    /// What the user just said (empty when composing history only).
    pub query: &'a str,
    /// Settled turns in the working set, oldest first.
    pub turns: &'a VecDeque<TurnRecord>,
    /// Rolling summary of turns folded out of the working set.
    pub summary: &'a str,
    pub recall: &'a Recall,
    pub config: &'a ContextConfig,
}

/// One contributor to the system block of every prompt.
#[async_trait]
pub trait ContextSource: Send + Sync {
    /// Stable name for logs.
    fn name(&self) -> &str;
    /// This source's section for the next prompt, or `None`.
    async fn render(&self, view: &ContextView<'_>) -> Option<String>;
}

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// The immutable charter plus the spoken-output contract.
pub struct Charter(String);

impl Default for Charter {
    fn default() -> Self {
        Self(format!("{}\n\n{TALKING_DIRECTIVE}", Constitution::default().render()))
    }
}

#[async_trait]
impl ContextSource for Charter {
    fn name(&self) -> &str {
        "charter"
    }
    async fn render(&self, _: &ContextView<'_>) -> Option<String> {
        Some(self.0.clone())
    }
}

/// The operator's system prompt (`ContextConfig::system_instruction`).
pub struct SystemPrompt;

#[async_trait]
impl ContextSource for SystemPrompt {
    fn name(&self) -> &str {
        "system_prompt"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        non_empty(v.config.system_instruction.clone())
    }
}

/// The per-session overlay (`ContextConfig::session_instruction`).
pub struct SessionInstruction;

#[async_trait]
impl ContextSource for SessionInstruction {
    fn name(&self) -> &str {
        "session_instruction"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        non_empty(v.config.session_instruction.clone())
    }
}

/// The rolling summary of older turns.
pub struct RollingSummary;

#[async_trait]
impl ContextSource for RollingSummary {
    fn name(&self) -> &str {
        "rolling_summary"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        non_empty(v.summary.to_string()).map(|s| format!("Summary of the earlier conversation: {s}"))
    }
}

/// Summarised-away turns that match what the user just said.
pub struct RecalledExcerpts;

#[async_trait]
impl ContextSource for RecalledExcerpts {
    fn name(&self) -> &str {
        "recall"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        let hits = v.recall.search(v.query, v.config.recall_top_k);
        (!hits.is_empty()).then(|| format!("Relevant earlier conversation:\n{}", hits.join("\n")))
    }
}

/// After a barge-in: what was heard and what was left unsaid.
pub struct InterruptionNote;

#[async_trait]
impl ContextSource for InterruptionNote {
    fn name(&self) -> &str {
        "interruption"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        let t = v.turns.back().filter(|t| t.interrupted)?;
        Some(format!(
            "The user interrupted your previous reply. They heard only: \"{}\". You had planned to \
             continue: \"{}\". Do not repeat what they heard; respond to what they say now.",
            t.assistant, t.unspoken
        ))
    }
}
