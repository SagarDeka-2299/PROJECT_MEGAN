//! # `traits::answer_check` — AnswerCheck (system 1)
//!
//! When the semantic cache finds an answer prepared for a question that means
//! about the same, system 1 decides how to use it: **deliver it as it is**, or
//! give it to the LLM (system 2) **as context** for a reply of its own.

use async_trait::async_trait;

use crate::traits::ChatPrompt;

#[async_trait]
pub trait AnswerCheck: Send + Sync + 'static {
    /// `true` when `answer` (prepared for `question`) answers `user_said`
    /// exactly and is still right given `history`. A failure or `false`
    /// sends the answer to the LLM as context instead.
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool>;
}
