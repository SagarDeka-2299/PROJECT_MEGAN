//! # `context::summary` — rolling-summary compaction
//!
//! When the working set outgrows its budget, the oldest turns are folded into
//! a rolling summary by an LLM (by default the conversation model itself; the
//! consumer may pass a dedicated summarizer engine).

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;

use crate::traits::{ChatPrompt, ThinkingEngine};

/// Folds a batch of rendered turns into a compact summary.
#[async_trait]
pub trait Summarizer: Send + Sync {
    async fn summarize(&self, turns: &[String]) -> anyhow::Result<String>;
}

/// LLM-backed summarizer.
pub struct LlmSummarizer {
    engine: Arc<dyn ThinkingEngine>,
    target_chars: usize,
}

impl LlmSummarizer {
    pub fn new(engine: Arc<dyn ThinkingEngine>, target_chars: usize) -> Self {
        Self { engine, target_chars }
    }
}

#[async_trait]
impl Summarizer for LlmSummarizer {
    async fn summarize(&self, turns: &[String]) -> anyhow::Result<String> {
        let system = format!(
            "Summarize the conversation history you are given into at most ~{} characters. \
             Preserve names, facts, decisions, and open threads; drop pleasantries. \
             Write a dense third-person summary, no preamble.",
            self.target_chars
        );
        let mut stream = self.engine.generate(&ChatPrompt::single(system, turns.join("\n"))).await?;
        let mut out = String::new();
        while let Some(tok) = stream.next().await {
            out.push_str(&tok?);
        }
        anyhow::ensure!(!out.trim().is_empty(), "summarizer returned nothing");
        Ok(out.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn llm_summarizer_collects_the_stream() {
        let s = LlmSummarizer::new(Arc::new(crate::traits::EchoLlm), 600);
        assert!(!s.summarize(&["user: hello".into()]).await.unwrap().is_empty());
    }
}
