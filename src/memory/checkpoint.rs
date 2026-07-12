//! # `memory::checkpoint` — Memory Imprints & Perfect Recall
//!
//! This module provides:
//!
//! 1. **[`MemoryImprint`]** — a structured record of a significant moment
//!    in the conversation (user spoke, assistant replied, barge-in, topic shift, etc.)
//!
//! 2. **[`PerfectRecall`]** — a pluggable async trait for persisting imprints
//!    and running semantic queries.  Implement this to wire in a graph database
//!    (e.g. Neo4j), a vector store (e.g. Qdrant), or any other backend.
//!
//! 3. **[`VoidRecall`]** — a no-op stub that satisfies the trait with
//!    zero-cost operations.  Used until a real backend is integrated.
//!
//! ## Persistence
//!
//! The [`PerfectRecall`] trait is the interface to durable, persisted memory.
//! [`VoidRecall`] is the default before a real backend is wired — a no-op store
//! where nothing persists. [`MemoryImprint`] events are the durable records of
//! each moment that a real store could replay or re-traverse via a graph.
//!
//! ## Future Integration Points
//!
//! When a real store is wired:
//! - `imprint()` persists events to a graph DB with relationship edges
//!   (e.g. `FOLLOWS`, `TOPIC_SHIFTS_TO`, `INTERRUPTED_BY`)
//! - `semantic_query()` retrieves semantically relevant older turns from a
//!   vector-indexed store (e.g. Qdrant + sentence-transformers embeddings)

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

// ─────────────────────────────────────────────────────────────────────────────

/// A significant event checkpoint in VESPER's conversation timeline.
///
/// Imprints are sent to the [`PerfectRecall`] backend and kept in an
/// in-memory log inside the [`Engram`] for intra-session graph reasoning.
///
/// [`Engram`]: crate::memory::memory_node::Engram
#[derive(Debug, Clone)]
pub struct MemoryImprint {
    /// Monotonic conversation turn when this imprint was made.
    /// Turns increment on each `UserTranscript` ingest.
    pub turn_index: u64,

    /// Wall-clock time of the event.
    pub timestamp: Instant,

    /// What kind of event this imprint records.
    pub kind: ImprintKind,
}

/// The categories of conversation events that can be imprinted.
#[derive(Debug, Clone)]
pub enum ImprintKind {
    /// The user produced a complete spoken utterance (after ASR).
    UserSpoke {
        /// The transcript of what was said.
        transcript: String,
        /// Approximate duration in seconds.
        duration_secs: f32,
    },

    /// VESPER produced a full response.
    AssistantReplied {
        /// The full response text.
        text: String,
    },

    /// User started talking while the agent was still speaking. Cancels the
    /// LLM stream and captures the `partial_thought` as an `UnspokenThought`.
    BargIn {
        /// How far the response had progressed (0.0–1.0 estimate).
        completion_ratio: f32,
        /// The partial text that was cut off, if captured.
        partial_thought: Option<String>,
    },

    /// The conversation appears to have shifted to a new topic.
    /// Records the transition so context assembly can weight recent topics.
    TopicShift {
        /// Summary of the previous topic.
        previous_summary: String,
        /// Label for the new topic.
        new_topic: String,
    },

    /// The detected emotional context changed.
    EmotionChange {
        from: String,
        to: String,
    },

    /// A semantic memory retrieval was performed against the [`PerfectRecall`] store.
    SemanticRetrieval {
        /// The query used.
        query: String,
        /// Number of results returned.
        result_count: usize,
    },
}

impl MemoryImprint {
    /// Convenience constructor.
    pub fn new(turn_index: u64, kind: ImprintKind) -> Self {
        Self {
            turn_index,
            timestamp: Instant::now(),
            kind,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// Trait for a pluggable conversation persistence and retrieval backend.
///
/// Implement this trait to wire in Neo4j (graph), Qdrant (vector), or any
/// other backend.  The [`Engram`] holds an `Arc<dyn PerfectRecall>`.
///
/// # Implementation Notes
/// - `imprint` is fire-and-forget — errors should be logged but not fatal.
/// - `semantic_query` returns plain text excerpts, not embeddings.
///   The caller assembles them into `ContextSection::SemanticMemory`.
/// - Both methods must be `Send + Sync`.
///
/// [`Engram`]: crate::memory::memory_node::Engram
pub trait PerfectRecall: Send + Sync {
    /// Persist a conversation imprint to the backing store.
    ///
    /// Called after each significant event.  Implementations should be
    /// non-blocking (async) and resilient to backend failures.
    fn imprint<'a>(
        &'a self,
        event: &'a MemoryImprint,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

    /// Run a semantic similarity query against stored conversation segments.
    ///
    /// Returns a list of relevant text excerpts (most relevant first).
    /// Returns `Vec::new()` if no relevant results or backend unavailable.
    fn semantic_query<'a>(
        &'a self,
        query: &'a str,
        top_k: usize,
    ) -> Pin<Box<dyn Future<Output = Vec<String>> + Send + 'a>>;
}

// ─────────────────────────────────────────────────────────────────────────────

/// No-op stub — used until a real recall backend is wired in. Nothing persists.
/// Replace `Arc::new(VoidRecall)` with your real store when ready.
pub struct VoidRecall;

impl PerfectRecall for VoidRecall {
    fn imprint<'a>(
        &'a self,
        _event: &'a MemoryImprint,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }

    fn semantic_query<'a>(
        &'a self,
        _query: &'a str,
        _top_k: usize,
    ) -> Pin<Box<dyn Future<Output = Vec<String>> + Send + 'a>> {
        Box::pin(async { vec![] })
    }
}

/// Convenience constructor for the void (no-op) recall store.
pub fn void_recall() -> Arc<dyn PerfectRecall> {
    Arc::new(VoidRecall)
}
