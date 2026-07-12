//! # `memory::context_query` — Context Extraction Descriptor
//!
//! A [`ContextQuery`] is the **declarative request** you hand to the
//! [`Engram`] before each LLM call.  It specifies:
//!
//! - How many recent turns of each modality to include
//! - Which optional modalities are active (emotional context, ambient sound)
//! - Semantic retrieval queries for older conversation segments (future: vector DB)
//! - The **layout order** of sections in the assembled prompt
//! - An optional character/token budget cap
//!
//! ## Design Intent
//!
//! The query is **constructed by the caller** (e.g. `oracle_loop` or an
//! experimental thinking model), not hardcoded in the memory node.  This lets
//! different LLM backends request exactly the context shape they need.
//!
//! [`Engram`]: crate::memory::memory_node::Engram

// ─────────────────────────────────────────────────────────────────────────────

/// Identifies a distinct section type in the assembled context prompt.
///
/// Used both in [`ContextLayout`] (ordering) and in [`ContextPayload`] (labelling).
///
/// [`ContextPayload`]: crate::memory::context_payload::ContextPayload
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContextSection {
    /// High-level system instruction / persona definition.
    /// Not extracted from buffers — injected by the LLM backend.
    SystemInstruction,

    /// Per-session overlay instruction layered on top of `SystemInstruction`
    /// for the current call only (e.g. "be brief", "you're roleplaying X").
    SessionInstruction,

    /// Latest emotional state label (from `EmotionalContext` buffer).
    EmotionalState,

    /// Ambient environment description (from `AmbientSound` buffer).
    AmbientContext,

    /// Chronological user ↔ assistant turn history.
    ConversationHistory,

    /// Metadata summaries of user audio segments (duration, energy).
    UserAudioHistory,

    /// Partial thoughts VESPER never finished due to barge-in interrupts.
    UnspokenThoughts,

    /// Semantically retrieved older conversation excerpts (future: vector store).
    SemanticMemory,

    /// The live current user query being processed — always the last section.
    CurrentTurn,
}

// ─────────────────────────────────────────────────────────────────────────────

/// Specifies the order sections appear in the assembled prompt.
///
/// The extractor renders sections **in this exact order**, skipping any
/// section that has no content to contribute.
#[derive(Debug, Clone)]
pub struct ContextLayout {
    /// Ordered list of sections to include.  Sections with no data are silently skipped.
    pub section_order: Vec<ContextSection>,
}

impl Default for ContextLayout {
    /// Sensible default layout that mirrors VESPER's cognitive priority order:
    /// system instruction → per-session overlay → emotional state →
    /// ambient context → conversation history → audio history → unspoken
    /// thoughts → semantic memory → current turn.
    fn default() -> Self {
        Self {
            section_order: vec![
                ContextSection::SystemInstruction,
                ContextSection::SessionInstruction,
                ContextSection::EmotionalState,
                ContextSection::AmbientContext,
                ContextSection::ConversationHistory,
                ContextSection::UserAudioHistory,
                ContextSection::UnspokenThoughts,
                ContextSection::SemanticMemory,
                ContextSection::CurrentTurn,
            ],
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// Declarative descriptor for a context extraction request.
///
/// Pass this to [`EngramHandle::extract_context`] before each LLM call.
///
/// # Example
/// ```rust
/// use vesper::memory::context_query::{ContextQuery, ContextLayout};
///
/// let query = ContextQuery {
///     recent_transcript_turns: 10,
///     recent_assistant_turns: 10,
///     recent_unspoken_turns: 3,
///     include_emotional_context: true,
///     include_ambient_sound: false,
///     include_audio_meta: false,
///     semantic_queries: vec![],
///     char_budget: Some(6000),
///     layout: ContextLayout::default(),
///     system_instruction: Some("You are VESPER, a sharp and precise AI assistant.".into()),
///     session_instruction: None,
///     current_turn: None,
/// };
/// ```
///
/// [`EngramHandle::extract_context`]: crate::memory::memory_node::EngramHandle::extract_context
#[derive(Debug, Clone)]
pub struct ContextQuery {
    // ── Recency windows ────────────────────────────────────────────────────

    /// Number of most-recent user transcript turns to include in history.
    pub recent_transcript_turns: usize,

    /// Number of most-recent assistant text turns to include in history.
    /// Usually matches `recent_transcript_turns` to keep the dialogue paired.
    pub recent_assistant_turns: usize,

    /// Number of most-recent unspoken (barge-in-interrupted) thoughts to include.
    pub recent_unspoken_turns: usize,

    // ── Optional modalities ────────────────────────────────────────────────

    /// Include the latest emotional context label (if any is stored).
    pub include_emotional_context: bool,

    /// Include the latest ambient sound label (if any is stored).
    pub include_ambient_sound: bool,

    /// Include user audio metadata summaries (duration, energy level).
    pub include_audio_meta: bool,

    // ── Semantic retrieval (future vector-store hook) ──────────────────────

    /// Text queries to run against the semantic memory store.
    ///
    /// Results are injected into the [`ContextSection::SemanticMemory`] slot.
    /// If the `ConversationStore` is a `NullConversationStore`, these are ignored.
    pub semantic_queries: Vec<String>,

    // ── Budget & layout ────────────────────────────────────────────────────

    /// Optional hard cap on total characters in the assembled payload.
    ///
    /// When set, the extractor trims the oldest history entries until the
    /// rendered string fits within the budget.  `CurrentTurn` and
    /// `SystemInstruction` are never trimmed.
    pub char_budget: Option<usize>,

    /// Layout descriptor — controls section order in the prompt.
    pub layout: ContextLayout,

    // ── Injected content ───────────────────────────────────────────────────

    /// Optional system-level instruction to inject into the prompt.
    ///
    /// If `None`, the extractor falls back to
    /// [`crate::memory::config::EngramConfig::system_instruction`].
    pub system_instruction: Option<String>,

    /// Optional per-session instruction overlay. Same fallback semantics
    /// as `system_instruction` — falls back to
    /// [`crate::memory::config::EngramConfig::session_instruction`]
    /// when `None`.
    pub session_instruction: Option<String>,

    /// The live user query for this turn.
    ///
    /// If `Some`, rendered as the `CurrentTurn` section (always last).
    /// If `None`, `CurrentTurn` section is skipped.
    pub current_turn: Option<String>,
}

impl Default for ContextQuery {
    /// Sensible defaults for a standard voice conversation turn.
    fn default() -> Self {
        Self {
            recent_transcript_turns:  10,
            recent_assistant_turns:   10,
            recent_unspoken_turns:     2,
            include_emotional_context: true,
            include_ambient_sound:     true,
            include_audio_meta:        false,
            semantic_queries:          vec![],
            char_budget:               Some(6_000),
            layout:                    ContextLayout::default(),
            system_instruction:        None,
            session_instruction:       None,
            current_turn:              None,
        }
    }
}
