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
    /// (empty: no words, and transcribed: spelling may differ): which of the
    /// user's `fillers` it was, a filler not among them, or no filler (go
    /// on anyway, or answer anew).
    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume>;

    /// The conversation state's questions about what the user just said.
    /// System 1 only recognises; the LLM extracts values.
    async fn inspect(&self, history: &ChatPrompt, user_said: &str, questions: &crate::conversation::Questions) -> anyhow::Result<crate::conversation::Verdict> {
        let _ = (history, user_said, questions);
        Ok(Default::default())
    }
}

/// System 1 on a paused answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// Go on: the user only acknowledged — filler `fillers[i]` (`Some(i)`,
    /// however it was transcribed) or one not in the list (`None`). The
    /// filler bank learns the sound.
    Filler(Option<usize>),
    /// Go on, but it was no filler: noise, talk not meant for the assistant,
    /// or a question the rest of the answer already answers.
    Continue,
    /// Drop the answer and answer what the user said.
    Answer,
}

impl Resume {
    pub fn goes_on(self) -> bool {
        self != Resume::Answer
    }
}
