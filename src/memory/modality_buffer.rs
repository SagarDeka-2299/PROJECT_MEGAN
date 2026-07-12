//! # `memory::modality_buffer` — Timestamped Ring Buffer per Modality
//!
//! Each modality in the [`Engram`] gets its own [`ModalityBuffer<T>`] —
//! a fixed-capacity ring buffer where each entry is tagged with a wall-clock
//! timestamp and a monotonic **turn index** from the conversation counter.
//!
//! When the buffer is full, the **oldest entry is evicted** (FIFO).
//! This gives us recency-first semantics with a bounded memory footprint.
//!
//! [`Engram`]: crate::memory::memory_node::Engram

use std::collections::VecDeque;
use std::time::Instant;

// ─────────────────────────────────────────────────────────────────────────────

/// A single buffered entry, tagged with time and conversation position.
#[derive(Debug, Clone)]
pub struct TimestampedEntry<T> {
    /// Wall-clock time when this entry was ingested.
    pub timestamp: Instant,
    /// Monotonic turn counter at the time of ingestion.
    /// Turn 0 = before any speech.  Increments on every `UserTranscript` event.
    pub turn_index: u64,
    /// The actual data for this modality.
    pub data: T,
}

// ─────────────────────────────────────────────────────────────────────────────

/// A fixed-capacity ring buffer that evicts the oldest entries when full.
///
/// # Type Parameter
/// `T` — the data type stored per entry (e.g. `String`, `AudioMeta`).
///
/// # Capacity
/// Set at construction.  When `push()` would exceed capacity, the oldest
/// entry is silently dropped.  This gives bounded memory with automatic
/// recency preference.
#[derive(Debug)]
pub struct ModalityBuffer<T> {
    ring: VecDeque<TimestampedEntry<T>>,
    capacity: usize,
}

impl<T: Clone> ModalityBuffer<T> {
    /// Create a new buffer with the given maximum number of entries.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "ModalityBuffer capacity must be > 0");
        Self {
            ring: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Push a new entry.  If the buffer is at capacity, the oldest is evicted.
    pub fn push(&mut self, data: T, turn_index: u64) {
        if self.ring.len() == self.capacity {
            self.ring.pop_front(); // evict oldest
        }
        self.ring.push_back(TimestampedEntry {
            timestamp: Instant::now(),
            turn_index,
            data,
        });
    }

    /// Iterate over the `n` most recent entries, oldest-first within that window.
    ///
    /// If the buffer has fewer than `n` entries, all are returned.
    pub fn recent_n(&self, n: usize) -> impl Iterator<Item = &TimestampedEntry<T>> {
        let start = self.ring.len().saturating_sub(n);
        self.ring.range(start..)
    }

    /// Iterate over all entries at or after `turn_index`, oldest-first.
    pub fn since_turn(&self, turn_index: u64) -> impl Iterator<Item = &TimestampedEntry<T>> {
        self.ring.iter().filter(move |e| e.turn_index >= turn_index)
    }

    /// Iterate over all entries, oldest-first.
    pub fn all(&self) -> impl Iterator<Item = &TimestampedEntry<T>> {
        self.ring.iter()
    }

    /// Number of entries currently stored.
    pub fn len(&self) -> usize {
        self.ring.len()
    }

    /// True if the buffer has no entries.
    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    /// The maximum number of entries this buffer can hold.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Remove all entries.
    pub fn clear(&mut self) {
        self.ring.clear();
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_recent() {
        let mut buf: ModalityBuffer<String> = ModalityBuffer::new(3);
        buf.push("a".into(), 1);
        buf.push("b".into(), 2);
        buf.push("c".into(), 3);

        let recent: Vec<_> = buf.recent_n(2).map(|e| e.data.as_str()).collect();
        assert_eq!(recent, vec!["b", "c"]);
    }

    #[test]
    fn evicts_oldest_when_full() {
        let mut buf: ModalityBuffer<String> = ModalityBuffer::new(2);
        buf.push("a".into(), 1);
        buf.push("b".into(), 2);
        buf.push("c".into(), 3); // "a" should be evicted

        let all: Vec<_> = buf.all().map(|e| e.data.as_str()).collect();
        assert_eq!(all, vec!["b", "c"]);
        assert_eq!(buf.len(), 2);
    }

    #[test]
    fn since_turn_filters_correctly() {
        let mut buf: ModalityBuffer<String> = ModalityBuffer::new(10);
        buf.push("old".into(), 1);
        buf.push("recent_a".into(), 5);
        buf.push("recent_b".into(), 6);

        let since: Vec<_> = buf.since_turn(5).map(|e| e.data.as_str()).collect();
        assert_eq!(since, vec!["recent_a", "recent_b"]);
    }

    #[test]
    fn recent_n_capped_at_buffer_len() {
        let mut buf: ModalityBuffer<u32> = ModalityBuffer::new(10);
        buf.push(1, 0);
        buf.push(2, 1);

        // Asking for 10 but only 2 exist
        let recent: Vec<_> = buf.recent_n(10).map(|e| e.data).collect();
        assert_eq!(recent.len(), 2);
    }
}
