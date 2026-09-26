//! # `traits::turn_judge` — TurnJudge (the system-1 brain)
//!
//! A fast, cheap judgement made while the user pauses: *are they done?* and,
//! if so, *what can be said right away* while the main LLM (system 2) thinks.
//! How it decides — a small LLM, a classifier service, rules — is entirely the
//! implementation's business; the core only sees the verdict.

use async_trait::async_trait;

use crate::traits::ChatPrompt;

/// The judge's answer for one utterance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnVerdict {
    /// The user has finished their turn; the reply may start now.
    pub complete: bool,
    /// A short phrase to speak immediately (e.g. "Sure, one sec.") while the
    /// main reply is generated. Used only when `complete` is true.
    pub filler: Option<String>,
}

/// Decides end of turn from the conversation and what the user just said.
#[async_trait]
pub trait TurnJudge: Send + Sync + 'static {
    /// * `history` — the context engine's view of the conversation so far
    ///   (system block + settled turns, without the current utterance).
    /// * `user_said` — everything the user has said in the current turn.
    ///
    /// Mark retry-safe failures with [`crate::error::transient`]. A failure
    /// never blocks a turn: the silence timer still ends it.
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict>;
}
