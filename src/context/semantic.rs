//! # `context::semantic` — the brain's semantic cache
//!
//! Answers prepared ahead of time, looked up by *meaning*: the user's query is
//! embedded and compared (cosine) with the cached questions. A match at or
//! above `semantic_cache_threshold` is a candidate; system 1
//! ([`AnswerCheck`](crate::traits::AnswerCheck)) then decides whether it is
//! delivered as it is or given to the LLM as context. An external, slow brain
//! fills the cache — it watches the conversation and prepares the answers to
//! questions it expects — through the session's `Director`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::Spec;
use crate::resilience::deadline;
use crate::traits::{Embedder, VectorStore};

/// Oldest entries go beyond this many.
const MAX_ENTRIES: usize = 1_024;
/// Where the answers live in the store.
pub const COLLECTION: &str = "answers";

/// A cached answer that matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub question: String,
    pub answer: String,
    pub score: f32,
}

pub struct SemanticCache {
    embedder: Arc<dyn Embedder>,
    /// The application's store (shared by every call), or a per-session one.
    store: Arc<dyn VectorStore>,
    timeout: Duration,
    threshold: f32,
}

impl SemanticCache {
    pub fn new(embedder: Arc<dyn Embedder>, store: Arc<dyn VectorStore>, spec: &Spec) -> Self {
        Self { embedder, store, timeout: Spec::ms(spec.embed_timeout_ms), threshold: spec.semantic_cache_threshold }
    }

    pub async fn len(&self) -> usize {
        self.store.list(COLLECTION).await.map_or(0, |l| l.len())
    }

    pub async fn is_empty(&self) -> bool {
        self.len().await == 0
    }

    async fn embed(&self, text: &str, timeout: Duration) -> anyhow::Result<Vec<f32>> {
        deadline(timeout, "embedding", self.embedder.embed(text)).await
    }

    /// Cache `answer` for `question` (and anything that means the same);
    /// replaces an earlier answer to the same question. Returns the size.
    pub async fn learn(&self, question: &str, answer: &str) -> anyhow::Result<usize> {
        let vector = self.embedder.embed(question).await?; // off the hot path: no deadline
        let mut items = self.store.list(COLLECTION).await?;
        for (id, _) in items.iter().filter(|(_, p)| p["question"] == question) {
            self.store.remove(COLLECTION, *id).await?;
        }
        items.retain(|(_, p)| p["question"] != question);
        if items.len() >= MAX_ENTRIES {
            self.store.remove(COLLECTION, items.remove(0).0).await?;
        }
        self.store.insert(COLLECTION, &vector, json!({ "question": question, "answer": answer })).await?;
        Ok(items.len() + 1)
    }

    pub async fn clear(&self) -> anyhow::Result<()> {
        for (id, _) in self.store.list(COLLECTION).await? {
            self.store.remove(COLLECTION, id).await?;
        }
        Ok(())
    }

    /// The best cached answer to `query`, and whether it is a candidate (at
    /// or above the threshold). `Ok(None)` when the cache is empty.
    pub async fn recall(&self, query: &str) -> anyhow::Result<Option<(Hit, bool)>> {
        if self.is_empty().await {
            return Ok(None);
        }
        let v = self.embed(query, self.timeout).await?;
        let best = self.store.search(COLLECTION, &v, 1).await?.into_iter().next().map(|h| Hit {
            question: h.payload["question"].as_str().unwrap_or_default().to_string(),
            answer: h.payload["answer"].as_str().unwrap_or_default().to_string(),
            score: h.score,
        });
        Ok(best.map(|h| {
            let hit = h.score >= self.threshold;
            (h, hit)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::{BagOfWords, MemoryStore};

    fn cache() -> SemanticCache {
        SemanticCache::new(Arc::new(BagOfWords), Arc::new(MemoryStore::default()), &Spec { semantic_cache_threshold: 0.8, ..Spec::default() })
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
        c.clear().await.unwrap();
        assert!(c.is_empty().await);
    }
}
