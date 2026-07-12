//! # `memory::store` — recall (full history) + archival (semantic) tiers
//!
//! The two out-of-context memory tiers behind the working set:
//!
//! - [`RecallStore`] — every turn kept verbatim, addressable by **id**, **turn
//!   index**, and **wall-clock time** (the temporal recall the agent's memory
//!   tools expose: "what did we say around 2pm / on turn 40").
//! - [`ArchivalStore`] — a semantic store for long-term knowledge / documents.
//!
//! Both are trait ports with in-memory reference implementations; a persistent
//! DB / vector backend slots in later behind the same traits (the dedicated DB
//! milestone). Methods take `&self` (interior mutability) so a store can be
//! shared as `Arc<dyn …>` across the pipeline.

use std::sync::Mutex;
use std::time::SystemTime;

/// Stable identifier for a stored turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemoryId(pub u64);

/// A verbatim conversation turn retained in the recall tier.
#[derive(Debug, Clone)]
pub struct StoredTurn {
    pub id: MemoryId,
    pub turn_index: u64,
    pub timestamp: SystemTime,
    /// "user" / "assistant" / etc.
    pub role: String,
    pub text: String,
}

/// Full-fidelity history, addressable by id / turn / time / text.
pub trait RecallStore: Send + Sync {
    /// Append a turn; returns its assigned id.
    fn put(&self, turn_index: u64, role: &str, text: &str) -> MemoryId;
    fn get_by_id(&self, id: MemoryId) -> Option<StoredTurn>;
    /// Turns with `lo <= turn_index <= hi`.
    fn by_turn_range(&self, lo: u64, hi: u64) -> Vec<StoredTurn>;
    /// Turns with `start <= timestamp <= end`.
    fn by_time_range(&self, start: SystemTime, end: SystemTime) -> Vec<StoredTurn>;
    /// Case-insensitive substring search (newest first), capped at `limit`.
    fn search_text(&self, query: &str, limit: usize) -> Vec<StoredTurn>;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Semantic / long-term knowledge store.
pub trait ArchivalStore: Send + Sync {
    fn upsert(&self, text: &str);
    /// Return up to `top_k` semantically-relevant entries.
    fn semantic_query(&self, query: &str, top_k: usize) -> Vec<String>;
}

// ── In-memory reference implementations ──────────────────────────────────────

/// In-memory [`RecallStore`] — a `Vec` guarded by a `Mutex` with a monotonic id.
#[derive(Default)]
pub struct InMemoryRecall {
    inner: Mutex<RecallInner>,
}

#[derive(Default)]
struct RecallInner {
    turns: Vec<StoredTurn>,
    next_id: u64,
}

impl InMemoryRecall {
    pub fn new() -> Self {
        Self::default()
    }
}

impl RecallStore for InMemoryRecall {
    fn put(&self, turn_index: u64, role: &str, text: &str) -> MemoryId {
        let mut g = self.inner.lock().unwrap();
        let id = MemoryId(g.next_id);
        g.next_id += 1;
        g.turns.push(StoredTurn {
            id,
            turn_index,
            timestamp: SystemTime::now(),
            role: role.to_string(),
            text: text.to_string(),
        });
        id
    }

    fn get_by_id(&self, id: MemoryId) -> Option<StoredTurn> {
        self.inner
            .lock()
            .unwrap()
            .turns
            .iter()
            .find(|t| t.id == id)
            .cloned()
    }

    fn by_turn_range(&self, lo: u64, hi: u64) -> Vec<StoredTurn> {
        self.inner
            .lock()
            .unwrap()
            .turns
            .iter()
            .filter(|t| t.turn_index >= lo && t.turn_index <= hi)
            .cloned()
            .collect()
    }

    fn by_time_range(&self, start: SystemTime, end: SystemTime) -> Vec<StoredTurn> {
        self.inner
            .lock()
            .unwrap()
            .turns
            .iter()
            .filter(|t| t.timestamp >= start && t.timestamp <= end)
            .cloned()
            .collect()
    }

    fn search_text(&self, query: &str, limit: usize) -> Vec<StoredTurn> {
        let q = query.to_lowercase();
        self.inner
            .lock()
            .unwrap()
            .turns
            .iter()
            .rev()
            .filter(|t| t.text.to_lowercase().contains(&q))
            .take(limit)
            .cloned()
            .collect()
    }

    fn len(&self) -> usize {
        self.inner.lock().unwrap().turns.len()
    }
}

/// In-memory [`ArchivalStore`] — naive lexical-overlap ranking, a stand-in for a
/// real vector store (which slots in behind this same trait later).
#[derive(Default)]
pub struct InMemoryArchival {
    entries: Mutex<Vec<String>>,
}

impl InMemoryArchival {
    pub fn new() -> Self {
        Self::default()
    }
}

impl ArchivalStore for InMemoryArchival {
    fn upsert(&self, text: &str) {
        self.entries.lock().unwrap().push(text.to_string());
    }

    fn semantic_query(&self, query: &str, top_k: usize) -> Vec<String> {
        let q_terms: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let mut scored: Vec<(usize, String)> = self
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|e| {
                let lc = e.to_lowercase();
                let score = q_terms.iter().filter(|t| lc.contains(*t)).count();
                (score, e.clone())
            })
            .filter(|(s, _)| *s > 0)
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        scored.into_iter().take(top_k).map(|(_, e)| e).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn recall_by_id_turn_time_and_text() {
        let r = InMemoryRecall::new();
        let t0 = SystemTime::now();
        let id0 = r.put(1, "user", "what is the capital of France");
        let _id1 = r.put(2, "assistant", "Paris");
        let id2 = r.put(3, "user", "and of Spain");

        assert_eq!(r.len(), 3);
        assert_eq!(r.get_by_id(id0).unwrap().text, "what is the capital of France");
        assert!(r.get_by_id(MemoryId(999)).is_none());

        let by_turn = r.by_turn_range(2, 3);
        assert_eq!(by_turn.len(), 2);
        assert_eq!(by_turn[0].turn_index, 2);

        let by_time = r.by_time_range(t0, SystemTime::now() + Duration::from_secs(1));
        assert_eq!(by_time.len(), 3);

        let hits = r.search_text("capital", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id0);

        // newest-first ordering on search
        let _ = id2;
        let spain = r.search_text("spain", 10);
        assert_eq!(spain[0].turn_index, 3);
    }

    #[test]
    fn archival_semantic_overlap_ranks_and_filters() {
        let a = InMemoryArchival::new();
        a.upsert("the user prefers concise spoken answers");
        a.upsert("the user is building a rust voice agent");
        a.upsert("unrelated note about gardening");

        let hits = a.semantic_query("rust voice agent", 2);
        assert!(!hits.is_empty());
        assert!(hits[0].contains("rust voice agent"));
        // a query with no overlap returns nothing
        assert!(a.semantic_query("quantum chromodynamics", 5).is_empty());
    }
}
