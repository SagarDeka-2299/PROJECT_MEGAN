//! # `traits::vector_store` — VectorStore (vectors kept by collection)
//!
//! Where the semantic cache keeps its prepared answers and the filler bank
//! its fillers. The **application** owns the store (shared by every call
//! and, later, by many users); the core only searches, adds and removes.
//! [`MemoryStore`] is an exact in-memory stub: per session, gone at its end.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::Value;

/// A stored vector that matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: u64,
    /// Cosine similarity to the query.
    pub score: f32,
    pub payload: Value,
}

#[async_trait]
pub trait VectorStore: Send + Sync + 'static {
    /// The `k` items of `collection` nearest to `vector` (cosine), best first.
    async fn search(&self, collection: &str, vector: &[f32], k: usize) -> anyhow::Result<Vec<Hit>>;
    /// Keep `vector` with its `payload`; its id.
    async fn insert(&self, collection: &str, vector: &[f32], payload: Value) -> anyhow::Result<u64>;
    async fn remove(&self, collection: &str, id: u64) -> anyhow::Result<()>;
    /// Replace item `id`'s payload (its vector stays).
    async fn update(&self, collection: &str, id: u64, payload: Value) -> anyhow::Result<()>;
    /// Every item of `collection` as `(id, payload)`, oldest first.
    async fn list(&self, collection: &str) -> anyhow::Result<Vec<(u64, Value)>>;
    /// Items `ids`' vectors, as the store holds them (a quantising store
    /// gives them back decoded: what its search scores against). Unknown
    /// ids are left out.
    async fn vectors(&self, collection: &str, ids: &[u64]) -> anyhow::Result<HashMap<u64, Vec<f32>>>;
}

/// One stored item: `(id, vector, payload)`.
type Item = (u64, Vec<f32>, Value);

/// Exact search over vectors held in memory.
#[derive(Default)]
pub struct MemoryStore {
    next: AtomicU64,
    items: Mutex<HashMap<String, Vec<Item>>>,
}

#[async_trait]
impl VectorStore for MemoryStore {
    async fn search(&self, collection: &str, vector: &[f32], k: usize) -> anyhow::Result<Vec<Hit>> {
        let items = self.items.lock().unwrap_or_else(|p| p.into_inner());
        let mut hits: Vec<Hit> = items
            .get(collection)
            .into_iter()
            .flatten()
            .map(|(id, v, payload)| Hit { id: *id, score: cosine(vector, v), payload: payload.clone() })
            .collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(k);
        Ok(hits)
    }

    async fn insert(&self, collection: &str, vector: &[f32], payload: Value) -> anyhow::Result<u64> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.items.lock().unwrap_or_else(|p| p.into_inner()).entry(collection.to_string()).or_default().push((id, vector.to_vec(), payload));
        Ok(id)
    }

    async fn remove(&self, collection: &str, id: u64) -> anyhow::Result<()> {
        if let Some(items) = self.items.lock().unwrap_or_else(|p| p.into_inner()).get_mut(collection) {
            items.retain(|(i, _, _)| *i != id);
        }
        Ok(())
    }

    async fn update(&self, collection: &str, id: u64, payload: Value) -> anyhow::Result<()> {
        if let Some(item) = self.items.lock().unwrap_or_else(|p| p.into_inner()).get_mut(collection).and_then(|items| items.iter_mut().find(|(i, _, _)| *i == id)) {
            item.2 = payload;
        }
        Ok(())
    }

    async fn vectors(&self, collection: &str, ids: &[u64]) -> anyhow::Result<HashMap<u64, Vec<f32>>> {
        let items = self.items.lock().unwrap_or_else(|p| p.into_inner());
        Ok(items.get(collection).into_iter().flatten().filter(|(id, _, _)| ids.contains(id)).map(|(id, v, _)| (*id, v.clone())).collect())
    }

    async fn list(&self, collection: &str) -> anyhow::Result<Vec<(u64, Value)>> {
        let items = self.items.lock().unwrap_or_else(|p| p.into_inner());
        Ok(items.get(collection).into_iter().flatten().map(|(id, _, p)| (*id, p.clone())).collect())
    }
}

/// Cosine similarity (0 for mismatched or zero vectors).
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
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
    use serde_json::json;

    #[tokio::test]
    async fn nearest_first_by_collection_and_removable() {
        let s = MemoryStore::default();
        let a = s.insert("x", &[1.0, 0.0], json!("a")).await.unwrap();
        s.insert("x", &[0.6, 0.8], json!("b")).await.unwrap();
        s.insert("y", &[1.0, 0.0], json!("other")).await.unwrap();
        let hits = s.search("x", &[1.0, 0.1], 5).await.unwrap();
        assert_eq!(hits.iter().map(|h| h.payload.clone()).collect::<Vec<_>>(), [json!("a"), json!("b")]);
        s.remove("x", a).await.unwrap();
        assert_eq!(s.list("x").await.unwrap().len(), 1);
        assert!(s.search("nothing", &[1.0, 0.0], 3).await.unwrap().is_empty());
    }
}
