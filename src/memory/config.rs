//! # `memory::config` — Engram Configuration
//!
//! [`EngramConfig`] controls the per-modality ring buffer capacities and
//! the actor mailbox depth.  Tune these based on expected conversation length
//! and available memory.
//!
//! `EngramConfig::focused()` creates a leaner configuration for
//! short-burst interactions with a minimal context footprint.

use crate::memory::context_query::{ContextLayout, ContextQuery};

/// Configuration for the [`Engram`] actor.
///
/// [`Engram`]: crate::memory::memory_node::Engram
#[derive(Debug, Clone)]
pub struct EngramConfig {
    // ── Instruction slots (template-engine inputs) ────────────────────────

    /// Primary persistent instruction — usually the LLM provider's
    /// `system_prompt`. Rendered inside the `<system>` section. Empty
    /// string means the section is skipped.
    pub system_instruction: String,

    /// Per-session overlay instruction layered on top of
    /// `system_instruction` for the current call only. Empty string means
    /// the `<session_instruction>` section is skipped.
    pub session_instruction: String,

    // ── Per-modality ring buffer capacities ───────────────────────────────

    /// Max number of user transcript entries to retain.
    /// Each entry is one ASR result (one utterance).  200 ≈ a long conversation.
    pub transcript_buffer_capacity: usize,

    /// Max number of assistant text entries to retain.
    pub assistant_buffer_capacity: usize,

    /// Max number of unspoken thought entries to retain.
    /// These are partial LLM outputs cut off by barge-in — VESPER's interrupted thoughts.
    pub unspoken_thought_capacity: usize,

    /// Max number of user audio metadata entries to retain.
    pub user_audio_meta_capacity: usize,

    /// Max number of assistant audio metadata entries to retain.
    pub assistant_audio_meta_capacity: usize,

    /// Max number of emotional context label entries to retain.
    pub emotional_context_capacity: usize,

    /// Max number of ambient sound label entries to retain.
    pub ambient_sound_capacity: usize,

    /// Max number of [`MemoryImprint`]s to keep in the in-memory log.
    ///
    /// [`MemoryImprint`]: crate::memory::checkpoint::MemoryImprint
    pub imprint_log_capacity: usize,

    // ── Actor channel ─────────────────────────────────────────────────────

    /// Depth of the [`Engram`] actor's mailbox channel.
    ///
    /// [`Engram`]: crate::memory::memory_node::Engram
    pub channel_capacity: usize,

    // ── Compaction + compose budget ───────────────────────────────────────

    /// Working-set size (turns above the compaction watermark) past which the
    /// head is summarized into the rolling summary.
    pub working_set_max_turns: usize,

    /// How many head turns to fold into the rolling summary per compaction.
    pub head_compact_turns: usize,

    /// Token budget for the composed context (see [`crate::memory::compose`]).
    pub compose_budget_tokens: usize,

    // ── Default extraction query ──────────────────────────────────────────

    /// The default [`ContextQuery`] used by `oracle_loop` when no custom
    /// query is provided.
    pub default_query: ContextQuery,
}

impl Default for EngramConfig {
    fn default() -> Self {
        Self {
            system_instruction:            String::new(),
            session_instruction:           String::new(),
            transcript_buffer_capacity:     200,
            assistant_buffer_capacity:      200,
            unspoken_thought_capacity:       50,
            user_audio_meta_capacity:       100,
            assistant_audio_meta_capacity:  100,
            emotional_context_capacity:     100,
            ambient_sound_capacity:          50,
            imprint_log_capacity:           500,
            channel_capacity:               128,
            working_set_max_turns:           24,
            head_compact_turns:               8,
            compose_budget_tokens:        3_000,
            default_query:                  ContextQuery::default(),
        }
    }
}

impl EngramConfig {
    /// Create a config tuned for short, focused interactions.
    ///
    /// Uses smaller buffers to reduce context window pressure — focused only
    /// on the immediate interaction.
    pub fn focused() -> Self {
        Self {
            system_instruction:            String::new(),
            session_instruction:           String::new(),
            transcript_buffer_capacity:    20,
            assistant_buffer_capacity:     20,
            unspoken_thought_capacity:      5,
            user_audio_meta_capacity:      10,
            assistant_audio_meta_capacity: 10,
            emotional_context_capacity:    20,
            ambient_sound_capacity:        10,
            imprint_log_capacity:         100,
            channel_capacity:              64,
            working_set_max_turns:         12,
            head_compact_turns:             4,
            compose_budget_tokens:      2_000,
            default_query: ContextQuery {
                recent_transcript_turns:   5,
                recent_assistant_turns:    5,
                recent_unspoken_turns:     1,
                include_emotional_context: true,
                include_ambient_sound:     false,
                include_audio_meta:        false,
                semantic_queries:          vec![],
                char_budget:               Some(3_000),
                layout:                    ContextLayout::default(),
                system_instruction:        None,
                session_instruction:       None,
                current_turn:              None,
            },
        }
    }
}
