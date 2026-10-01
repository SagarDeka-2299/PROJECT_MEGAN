//! # `traits::answer_check` — AnswerCheck (system 1's yes/no calls)
//!
//! - **Cached answer**: when the semantic cache finds an answer prepared for a
//!   question that means about the same, system 1 decides how to use it:
//!   **deliver it as it is**, or give it to the LLM (system 2) **as context**.
//! - **Paused answer**: when a sound paused the assistant mid-answer, system 1
//!   decides whether to **continue** that answer or drop it for a new one.

use async_trait::async_trait;

use crate::traits::ChatPrompt;

#[async_trait]
pub trait AnswerCheck: Send + Sync + 'static {
    /// `true` when `answer` (prepared for `question`) answers `user_said`
    /// exactly and is still right given `history`. A failure or `false`
    /// sends the answer to the LLM as context instead.
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool>;

    /// The assistant's answer was paused mid-way (`heard`: spoken so far,
    /// `unspoken`: the rest) by a sound in which the user said `user_said`
    /// (empty: no words). `true`: continue the answer where it stopped;
    /// `false`: drop it and answer what the user said.
    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str) -> anyhow::Result<bool>;
}
