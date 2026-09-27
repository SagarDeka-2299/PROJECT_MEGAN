//! # `context::semantic` — the brain's semantic cache
//!
//! Answers prepared ahead of time, looked up by *meaning*: the user's query is
//! embedded and compared (cosine) with the cached questions. A match at or
//! above `semantic_cache_threshold` is a candidate; system 1
//! ([`AnswerCheck`](crate::traits::AnswerCheck)) then decides whether it is
//! delivered as it is or given to the LLM as context. An external, slow brain
//! fills the cache — it watches the conversation and prepares the answers to
//! questions it expects — through the session's `Director`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::Spec;
use crate::resilience::deadline;
use crate::traits::Embedder;

/// Oldest entries go beyond this many.
const MAX_ENTRIES: usize = 1_024;
/// Teaching is off the hot path: it may wait out a cold connection.
const LEARN_TIMEOUT: Duration = Duration::from_secs(10);

/// A cached answer that matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub question: String,
    pub answer: String,
    pub score: f32,
}

struct Entry {
    question: String,
    answer: String,
    vector: Vec<f32>,
}

pub struct SemanticCache {
    embedder: Arc<dyn Embedder>,
    timeout: Duration,
    threshold: f32,
    entries: Mutex<Vec<Entry>>,
}

impl SemanticCache {
    pub fn new(embedder: Arc<dyn Embedder>, spec: &Spec) -> Self {
        Self { embedder, timeout: Spec::ms(spec.embed_timeout_ms), threshold: spec.semantic_cache_threshold, entries: Mutex::default() }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    async fn embed(&self, text: &str, timeout: Duration) -> anyhow::Result<Vec<f32>> {
        deadline(timeout, "embedding", self.embedder.embed(text)).await
    }

    /// Cache `answer` for `question` (and anything that means the same);
    /// replaces an earlier answer to the same question. Returns the size.
    pub async fn learn(&self, question: &str, answer: &str) -> anyhow::Result<usize> {
        let vector = self.embed(question, LEARN_TIMEOUT).await?;
        let mut entries = self.entries();
        entries.retain(|e| e.question != question);
        if entries.len() >= MAX_ENTRIES {
            entries.remove(0);
        }
        entries.push(Entry { question: question.to_string(), answer: answer.to_string(), vector });
        Ok(entries.len())
    }

    pub fn clear(&self) {
        self.entries().clear();
    }

    /// The best cached answer to `query`, and whether it is a candidate (at
    /// or above the threshold). `Ok(None)` when the cache is empty.
    pub async fn recall(&self, query: &str) -> anyhow::Result<Option<(Hit, bool)>> {
        if self.is_empty() {
            return Ok(None);
        }
        let v = self.embed(query, self.timeout).await?;
        let best = self
            .entries()
            .iter()
            .map(|e| (cosine(&v, &e.vector), e))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(score, e)| Hit { question: e.question.clone(), answer: e.answer.clone(), score });
        Ok(best.map(|h| {
            let hit = h.score >= self.threshold;
            (h, hit)
        }))
    }
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let (dot, na, nb) = a.iter().zip(b).fold((0f32, 0f32, 0f32), |(d, x, y), (p, q)| (d + p * q, x + p * p, y + q * q));
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::BagOfWords;

    fn cache() -> SemanticCache {
        SemanticCache::new(Arc::new(BagOfWords), &Spec { semantic_cache_threshold: 0.8, ..Spec::default() })
    }

    #[tokio::test]
    async fn a_question_in_other_words_finds_the_cached_answer() {
        let c = cache();
        assert_eq!(c.recall("anything").await.unwrap(), None, "empty cache: no lookup");
        c.learn("what is the weather in paris today", "Sunny, 24 degrees.").await.unwrap();
        c.learn("how tall is mount everest", "About 8,849 metres.").await.unwrap();
        let (hit, ok) = c.recall("today what is the weather in paris").await.unwrap().unwrap();
        assert!(ok && hit.answer == "Sunny, 24 degrees." && hit.score > 0.99);
        let (best, ok) = c.recall("book me a table for two").await.unwrap().unwrap();
        assert!(!ok && best.score < 0.8, "unrelated question must miss: {best:?}");
    }

    #[tokio::test]
    async fn learning_the_same_question_replaces_its_answer() {
        let c = cache();
        c.learn("q one", "old").await.unwrap();
        assert_eq!(c.learn("q one", "new").await.unwrap(), 1);
        assert_eq!(c.recall("q one").await.unwrap().unwrap().0.answer, "new");
        c.clear();
        assert!(c.is_empty());
    }
}
