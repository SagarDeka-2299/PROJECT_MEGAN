//! # `traits::turn_judge` — TurnJudge (the system-1 brain)
//!
//! A fast, cheap judgement made while the user pauses: *are they done?* If so
//! the main LLM (system 2) starts at once; if not, the judge may offer a short
//! backchannel ("Mm-hmm.") that is played while the user goes on.
//! How it decides — a small LLM, a classifier service, rules — is entirely the
//! implementation's business; the core only sees the verdict.

use async_trait::async_trait;

use crate::traits::ChatPrompt;

/// The judge's answer for one utterance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnVerdict {
    /// The user has finished their turn; the reply may start now.
    pub complete: bool,
    /// A short backchannel to play while the user continues (e.g. "Go on.").
    /// Used only when `complete` is false.
    pub filler: Option<String>,
    /// The words make no sense (mumbling or noise the STT turned into
    /// words): the judge's pick of phrase asking the user to say it again.
    pub repair: Option<String>,
    /// The judge's pick of phrase inviting the user on, should they go
    /// quiet now (used only when `complete` is false).
    pub nudge: Option<String>,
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

    /// Every filler this judge may return, so the session can voice them
    /// ahead of time (phrase → speech). Others are voiced on first use.
    fn fillers(&self) -> Vec<String> {
        Vec::new()
    }
}
