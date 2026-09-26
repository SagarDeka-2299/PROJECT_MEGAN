//! # `memory::summary` — rolling-summary compaction
//!
//! When the working set grows past its budget, the oldest turns are folded into
//! a rolling summary (and moved to the recall tier) instead of being dropped.
//! Summarization is a pluggable port:
//!
//! - [`LlmSummarizer`] drives it through a [`ThinkingEngine`] — in the default
//!   build that's the **local Gemma** model, so compaction stays on-device.
//! - [`ConcatSummarizer`] is a deterministic, dependency-free stub for tests and
//!   for builds without an LLM.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;

use crate::traits::{ChatPrompt, ThinkingEngine};

/// Folds a batch of turns into a compact summary string.
#[async_trait]
pub trait Summarizer: Send + Sync {
    async fn summarize(&self, turns: &[String]) -> anyhow::Result<String>;
}

/// LLM-backed summarizer (default: the local Gemma `ThinkingEngine`).
pub struct LlmSummarizer {
    engine: Arc<dyn ThinkingEngine>,
    /// Soft cap on the requested summary length (chars), included in the prompt.
    target_chars: usize,
}

impl LlmSummarizer {
    pub fn new(engine: Arc<dyn ThinkingEngine>) -> Self {
        Self { engine, target_chars: 600 }
    }
    pub fn with_target_chars(mut self, n: usize) -> Self {
        self.target_chars = n;
        self
    }
}

#[async_trait]
impl Summarizer for LlmSummarizer {
    async fn summarize(&self, turns: &[String]) -> anyhow::Result<String> {
        if turns.is_empty() {
            return Ok(String::new());
        }
        let system = format!(
            "Summarize the conversation history you are given into at most ~{} characters. \
             Preserve names, facts, decisions, and open threads; drop pleasantries. \
             Write a dense third-person summary, no preamble.",
            self.target_chars
        );
        let prompt = ChatPrompt::single(system, turns.join("\n"));
        let mut stream = self.engine.generate(&prompt).await?;
        let mut out = String::new();
        while let Some(tok) = stream.next().await {
            out.push_str(&tok?);
        }
        Ok(out.trim().to_string())
    }
}

/// Deterministic, LLM-free summarizer: a labelled, length-bounded concatenation.
/// Useful for tests and for builds with no thinking engine wired.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConcatSummarizer {
    pub max_chars: usize,
}

impl ConcatSummarizer {
    pub fn new(max_chars: usize) -> Self {
        Self { max_chars }
    }
}

#[async_trait]
impl Summarizer for ConcatSummarizer {
    async fn summarize(&self, turns: &[String]) -> anyhow::Result<String> {
        if turns.is_empty() {
            return Ok(String::new());
        }
        let joined = turns.join(" | ");
        let cap = if self.max_chars == 0 { 400 } else { self.max_chars };
        let body: String = joined.chars().take(cap).collect();
        Ok(format!("[summary of {} turns] {}", turns.len(), body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concat_summarizer_is_deterministic_and_bounded() {
        let s = ConcatSummarizer::new(20);
        assert_eq!(s.summarize(&[]).await.unwrap(), "");
        let out = s
            .summarize(&["alpha".into(), "beta".into(), "gamma".into()])
            .await
            .unwrap();
        assert!(out.starts_with("[summary of 3 turns] "));
    }

    #[tokio::test]
    async fn llm_summarizer_collects_engine_stream() {
        // EchoLlm streams a canned multi-token response; we just verify the
        // summarizer concatenates the stream into a non-empty string.
        let engine: Arc<dyn ThinkingEngine> = Arc::new(crate::traits::EchoLlm);
        let s = LlmSummarizer::new(engine);
        let out = s.summarize(&["hello".into(), "world".into()]).await.unwrap();
        assert!(!out.is_empty());
    }
}
