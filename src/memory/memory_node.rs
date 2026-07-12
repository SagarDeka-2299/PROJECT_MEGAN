//! # `memory::memory_node` — The Engram Actor
//!
//! **ENGRAM — Encoded Narrative & Grounded Recall Augmentation Module.** A
//! dedicated async Tokio task that owns all multi-modal context buffers for one
//! session and responds to extraction queries from `oracle_loop`. It is what
//! lets the agent reference things said earlier in the conversation, track
//! emotional-context labels, and assemble grounded context for each LLM call.
//! Each session gets its own isolated Engram — there is no shared global memory.
//!
//! ## Actor Model
//!
//! Rather than sharing a `Mutex`-locked struct, the memory subsystem runs
//! as a **message-passing actor**:
//!
//! ```text
//!  oracle_loop ──► EngramHandle ──► mpsc channel ──► Engram (task)
//!                            ▲                                      │
//!                            └────── oneshot reply ─────────────────┘
//! ```
//!
//! This means:
//! - **No lock contention** — only one task touches the buffers at a time
//! - **Async-native** — ingest is fire-and-forget; extract is a one-shot RPC
//! - **Backpressure-aware** — channel capacity is configurable
//!
//! ## Extraction
//!
//! When `extract_context` is called, the actor:
//! 1. Reads each requested modality's buffer for recent entries
//! 2. Interleaves user/assistant turns into chronological conversation history
//! 3. Optionally calls `PerfectRecall::semantic_query` for older excerpts
//! 4. Assembles a [`ContextPayload`] in the layout order from [`ContextQuery`]
//! 5. Applies char budget trimming if requested
//! 6. Sends the payload back via a `oneshot` channel

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use crate::memory::{
    blocks::MemoryBlocks,
    budget::{HeuristicCounter, TokenCounter},
    checkpoint::{ImprintKind, MemoryImprint, PerfectRecall, VoidRecall},
    compose::{compose as do_compose, ComposeRequest},
    config::EngramConfig,
    context_payload::{ContextPayload, PayloadSection},
    context_query::{ContextQuery, ContextSection},
    directive::{Constitution, DirectiveStack, Mode, RoleDirective},
    modality::{AudioMeta, NeuralImpression},
    modality_buffer::ModalityBuffer,
    summary::{ConcatSummarizer, Summarizer},
    tools::MemoryToolGroup,
};

// ─────────────────────────────────────────────────────────────────────────────
// Message type
// ─────────────────────────────────────────────────────────────────────────────

/// Messages the [`Engram`] actor accepts on its mailbox.
pub enum EngramMsg {
    /// Ingest a new [`NeuralImpression`] from any pipeline stage.
    Ingest(NeuralImpression),

    /// Extract a structured context payload.
    ///
    /// The reply is sent via a `oneshot` channel so the caller can `await` it.
    ExtractContext {
        query: ContextQuery,
        reply: oneshot::Sender<ContextPayload>,
    },

    /// Compose the full layered context (directives + memory + tools + turn) for
    /// the given mode. Returns the rendered prompt string.
    Compose {
        mode: Mode,
        current_turn: Option<String>,
        reply: oneshot::Sender<String>,
    },

    /// Cleanly shut down the actor.
    Shutdown,
}

// ─────────────────────────────────────────────────────────────────────────────
// Actor struct
// ─────────────────────────────────────────────────────────────────────────────

/// VESPER's memory formation and retrieval engine.
///
/// Instantiated and run inside a `tokio::spawn` task via [`EngramHandle::spawn`].
/// External code only ever holds a [`EngramHandle`].
pub struct Engram {
    // ── Static configuration (template-engine instruction slots etc.) ─────
    config: EngramConfig,

    // ── Per-modality ring buffers ─────────────────────────────────────────
    transcripts:       ModalityBuffer<String>,
    assistant_texts:   ModalityBuffer<String>,
    unspoken_thoughts: ModalityBuffer<String>,
    user_audio_meta:   ModalityBuffer<AudioMeta>,
    asst_audio_meta:   ModalityBuffer<AudioMeta>,
    emotional_context: ModalityBuffer<String>,
    ambient_sound:     ModalityBuffer<String>,

    // ── Imprint log ───────────────────────────────────────────────────────
    imprints:            Vec<MemoryImprint>,
    imprint_log_capacity: usize,

    // ── Persistent recall backend ──────────────────────────────────────────
    /// External memory — the graph/vector store where imprints persist across
    /// sessions.  `VoidRecall` until a real backend is wired.
    recall: Arc<dyn PerfectRecall>,

    // ── Monotonic turn counter ────────────────────────────────────────────
    /// Incremented every time a `UserTranscript` is ingested.
    turn_counter: u64,

    // ── Context-engine state ───────────────────────────────────────────────
    /// Immutable charter, rendered at the top of every composed context.
    constitution: Constitution,
    /// Self-editing in-context memory blocks.
    blocks: MemoryBlocks,
    /// Compacted summary of the conversation HEAD (older turns).
    rolling_summary: String,
    /// Turns with `turn_index <= compacted_watermark` are folded into
    /// `rolling_summary`; the working set is everything above it.
    compacted_watermark: u64,
    /// Summarizer for head compaction (defaults to the conversation LLM).
    summarizer: Arc<dyn Summarizer>,
    /// Token estimator for budgeting the composed context.
    counter: Arc<dyn TokenCounter>,
}

impl Engram {
    fn new(
        config: &EngramConfig,
        recall: Arc<dyn PerfectRecall>,
        constitution: Constitution,
        summarizer: Arc<dyn Summarizer>,
        counter: Arc<dyn TokenCounter>,
    ) -> Self {
        Self {
            transcripts:         ModalityBuffer::new(config.transcript_buffer_capacity),
            assistant_texts:     ModalityBuffer::new(config.assistant_buffer_capacity),
            unspoken_thoughts:   ModalityBuffer::new(config.unspoken_thought_capacity),
            user_audio_meta:     ModalityBuffer::new(config.user_audio_meta_capacity),
            asst_audio_meta:     ModalityBuffer::new(config.assistant_audio_meta_capacity),
            emotional_context:   ModalityBuffer::new(config.emotional_context_capacity),
            ambient_sound:       ModalityBuffer::new(config.ambient_sound_capacity),
            imprints:            Vec::with_capacity(config.imprint_log_capacity.min(256)),
            imprint_log_capacity: config.imprint_log_capacity,
            recall,
            turn_counter: 0,
            constitution,
            blocks: MemoryBlocks::new(),
            rolling_summary: String::new(),
            compacted_watermark: 0,
            summarizer,
            counter,
            config: config.clone(),
        }
    }

    // ── Ingest ──────────────────────────────────────────────────────────────

    fn ingest(&mut self, impression: NeuralImpression) {
        let turn = self.turn_counter;
        debug!(target: "engram", modality = impression.modality_name(), turn, "📥 impression");

        match impression {
            NeuralImpression::UserTranscript(text) => {
                // Increment turn BEFORE storing so this entry gets the new turn index
                self.turn_counter += 1;
                let turn = self.turn_counter;
                self.record_imprint(MemoryImprint::new(
                    turn,
                    ImprintKind::UserSpoke { transcript: text.clone(), duration_secs: 0.0 },
                ));
                self.transcripts.push(text, turn);
            }
            NeuralImpression::AssistantText(text) => {
                self.record_imprint(MemoryImprint::new(
                    turn,
                    ImprintKind::AssistantReplied { text: text.clone() },
                ));
                self.assistant_texts.push(text, turn);
            }
            NeuralImpression::UnspokenThought(thought) => {
                self.record_imprint(MemoryImprint::new(
                    turn,
                    ImprintKind::BargIn {
                        completion_ratio: 0.0,
                        partial_thought: Some(thought.clone()),
                    },
                ));
                self.unspoken_thoughts.push(thought, turn);
            }
            NeuralImpression::UserAudioMeta(meta) => {
                self.user_audio_meta.push(meta, turn);
            }
            NeuralImpression::AssistantAudioMeta(meta) => {
                self.asst_audio_meta.push(meta, turn);
            }
            NeuralImpression::EmotionalContext(label) => {
                let prev = self.emotional_context.recent_n(1)
                    .next()
                    .map(|e| e.data.clone());
                if prev.as_deref() != Some(&label) {
                    self.record_imprint(MemoryImprint::new(
                        turn,
                        ImprintKind::EmotionChange {
                            from: prev.unwrap_or_default(),
                            to: label.clone(),
                        },
                    ));
                }
                self.emotional_context.push(label, turn);
            }
            NeuralImpression::AmbientSound(label) => {
                self.ambient_sound.push(label, turn);
            }
        }
    }

    fn record_imprint(&mut self, imprint: MemoryImprint) {
        if self.imprints.len() >= self.imprint_log_capacity {
            self.imprints.remove(0); // evict oldest
        }
        // Fire-and-forget checkpoint to external recall backend
        let recall = self.recall.clone();
        let imp_clone = imprint.clone();
        tokio::spawn(async move {
            recall.imprint(&imp_clone).await;
        });
        self.imprints.push(imprint);
    }

    // ── Extract Context ────────────────────────────────────────────────────

    async fn extract_context(&self, query: &ContextQuery) -> ContextPayload {
        let mut payload = ContextPayload::empty();

        for section_type in &query.layout.section_order {
            let maybe_section = self.build_section(section_type, query).await;
            if let Some(section) = maybe_section {
                if !section.content.trim().is_empty() {
                    payload.push_section(section);
                }
            }
        }

        if let Some(budget) = query.char_budget {
            payload.trim_to_budget(budget);
        }

        payload
    }

    async fn build_section(
        &self,
        section_type: &ContextSection,
        query: &ContextQuery,
    ) -> Option<PayloadSection> {
        match section_type {
            ContextSection::SystemInstruction => {
                // Per-query override wins; otherwise fall back to the
                // session-level system_instruction baked into config.
                let text = query
                    .system_instruction
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        let s = self.config.system_instruction.clone();
                        if s.trim().is_empty() { None } else { Some(s) }
                    });
                text.map(|s| PayloadSection::new(ContextSection::SystemInstruction, s))
            }

            ContextSection::SessionInstruction => {
                let text = query
                    .session_instruction
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        let s = self.config.session_instruction.clone();
                        if s.trim().is_empty() { None } else { Some(s) }
                    });
                text.map(|s| PayloadSection::new(ContextSection::SessionInstruction, s))
            }

            ContextSection::EmotionalState => {
                if !query.include_emotional_context { return None; }
                let label = self.emotional_context.recent_n(1).next()?;
                Some(PayloadSection::new(ContextSection::EmotionalState, label.data.clone()))
            }

            ContextSection::AmbientContext => {
                if !query.include_ambient_sound { return None; }
                let label = self.ambient_sound.recent_n(1).next()?;
                Some(PayloadSection::new(ContextSection::AmbientContext, label.data.clone()))
            }

            ContextSection::ConversationHistory => {
                let n = query.recent_transcript_turns.max(query.recent_assistant_turns);
                if n == 0 { return None; }

                // Merge user + assistant turns, sort by turn index (chronological)
                let mut turns: Vec<(u64, &str, &str)> = vec![];
                for e in self.transcripts.recent_n(query.recent_transcript_turns) {
                    turns.push((e.turn_index, "user", &e.data));
                }
                for e in self.assistant_texts.recent_n(query.recent_assistant_turns) {
                    turns.push((e.turn_index, "assistant", &e.data));
                }
                turns.sort_by_key(|(t, _, _)| *t);

                if turns.is_empty() { return None; }

                let lines: Vec<String> = turns
                    .iter()
                    .map(|(_, role, text)| format!("{}: {}", role, text))
                    .collect();

                Some(PayloadSection::new(ContextSection::ConversationHistory, lines.join("\n")))
            }

            ContextSection::UserAudioHistory => {
                if !query.include_audio_meta { return None; }
                let entries: Vec<String> = self.user_audio_meta
                    .recent_n(5)
                    .map(|e| format!("[turn {}] {}", e.turn_index, e.data.summary()))
                    .collect();
                if entries.is_empty() { return None; }
                Some(PayloadSection::new(ContextSection::UserAudioHistory, entries.join("\n")))
            }

            ContextSection::UnspokenThoughts => {
                let n = query.recent_unspoken_turns;
                if n == 0 { return None; }
                let thoughts: Vec<String> = self.unspoken_thoughts
                    .recent_n(n)
                    .map(|e| format!("— {}", e.data))
                    .collect();
                if thoughts.is_empty() { return None; }
                Some(PayloadSection::new(ContextSection::UnspokenThoughts, thoughts.join("\n")))
            }

            ContextSection::SemanticMemory => {
                if query.semantic_queries.is_empty() { return None; }
                let mut all_results: Vec<String> = vec![];
                for q in &query.semantic_queries {
                    let results = self.recall.semantic_query(q, 3).await;
                    if !results.is_empty() {
                        self.fire_semantic_imprint(q, results.len());
                    }
                    all_results.extend(results);
                }
                if all_results.is_empty() { return None; }
                Some(PayloadSection::new(ContextSection::SemanticMemory, all_results.join("\n---\n")))
            }

            ContextSection::CurrentTurn => {
                query.current_turn.as_ref().map(|q| {
                    PayloadSection::new(ContextSection::CurrentTurn, format!("user: {}", q))
                })
            }
        }
    }

    // ── Compose (the layered context the brain pulls) ───────────────────────

    /// Assemble the full token-budgeted context for `mode` + `current_turn`:
    /// directives ▸ memory blocks ▸ rolling summary ▸ working-set history ▸
    /// memory tools ▸ current turn. Working-set history is everything above the
    /// compaction watermark (the head lives in `rolling_summary`).
    fn compose(&self, mode: Mode, current_turn: Option<String>) -> String {
        let stack = DirectiveStack::new(&self.constitution, mode, RoleDirective::default());

        let mut turns: Vec<(u64, &str, &str)> = Vec::new();
        for e in self.transcripts.all() {
            if e.turn_index > self.compacted_watermark {
                turns.push((e.turn_index, "user", &e.data));
            }
        }
        for e in self.assistant_texts.all() {
            if e.turn_index > self.compacted_watermark {
                turns.push((e.turn_index, "assistant", &e.data));
            }
        }
        turns.sort_by_key(|(t, _, _)| *t);
        let history: Vec<String> = turns
            .iter()
            .map(|(_, r, t)| format!("{r}: {t}"))
            .collect();

        let tools = MemoryToolGroup::descriptors();
        // Render the current turn with a `user:` role so the LLM sees it as a
        // user message (matching how history lines and `extract_context` are
        // formatted) rather than a bare line it might continue/echo.
        let current_rendered = current_turn.as_ref().map(|q| format!("user: {q}"));
        let req = ComposeRequest {
            directives: &stack,
            world_model: None,
            blocks: &self.blocks,
            rolling_summary: &self.rolling_summary,
            recent_history: &history,
            retrieved: &[],
            tools: &tools,
            current_turn: current_rendered.as_deref(),
        };
        do_compose(&req, self.config.compose_budget_tokens, self.counter.as_ref())
    }

    /// Head-only compaction: when the working set exceeds the cap, fold the
    /// oldest `head_compact_turns` (plus the prior summary) into `rolling_summary`
    /// and advance the watermark. The recent tail stays verbatim.
    async fn maybe_compact(&mut self) {
        let working = self.turn_counter.saturating_sub(self.compacted_watermark) as usize;
        let head_n = self.config.head_compact_turns as u64;
        if head_n == 0 || working <= self.config.working_set_max_turns {
            return;
        }
        let lo = self.compacted_watermark + 1;
        let hi = self.compacted_watermark + head_n;

        let mut turns: Vec<(u64, &'static str, String)> = Vec::new();
        for e in self.transcripts.all() {
            if e.turn_index >= lo && e.turn_index <= hi {
                turns.push((e.turn_index, "user", e.data.clone()));
            }
        }
        for e in self.assistant_texts.all() {
            if e.turn_index >= lo && e.turn_index <= hi {
                turns.push((e.turn_index, "assistant", e.data.clone()));
            }
        }
        turns.sort_by_key(|(t, _, _)| *t);
        if turns.is_empty() {
            self.compacted_watermark = hi;
            return;
        }

        let mut batch: Vec<String> = Vec::new();
        if !self.rolling_summary.is_empty() {
            batch.push(format!("Previous summary: {}", self.rolling_summary));
        }
        batch.extend(turns.into_iter().map(|(_, r, t)| format!("{r}: {t}")));

        match self.summarizer.summarize(&batch).await {
            Ok(s) => self.rolling_summary = s,
            Err(e) => warn!(target: "engram", error = %format!("{e:#}"), "head compaction failed"),
        }
        self.compacted_watermark = hi;
        debug!(target: "engram", watermark = self.compacted_watermark, "📚 compacted head into rolling summary");
    }

    fn fire_semantic_imprint(&self, query: &str, result_count: usize) {
        let recall = self.recall.clone();
        let imprint = MemoryImprint::new(
            self.turn_counter,
            ImprintKind::SemanticRetrieval { query: query.to_owned(), result_count },
        );
        tokio::spawn(async move { recall.imprint(&imprint).await; });
    }

    // ── Run loop ───────────────────────────────────────────────────────────

    async fn run(mut self, mut rx: mpsc::Receiver<EngramMsg>) {
        info!(target: "engram", "🧠 Engram online — VESPER is remembering");

        while let Some(msg) = rx.recv().await {
            match msg {
                EngramMsg::Ingest(impression) => {
                    // Compact at turn-end (after the assistant reply) so the
                    // summarizer LLM call overlaps playback, not the live turn.
                    let turn_end = matches!(impression, NeuralImpression::AssistantText(_));
                    self.ingest(impression);
                    if turn_end {
                        self.maybe_compact().await;
                    }
                }

                EngramMsg::Compose { mode, current_turn, reply } => {
                    let ctx = self.compose(mode, current_turn);
                    if reply.send(ctx).is_err() {
                        warn!(target: "engram", "compose reply channel dropped");
                    }
                }

                EngramMsg::ExtractContext { query, reply } => {
                    let payload = self.extract_context(&query).await;
                    debug!(
                        target: "engram",
                        sections = payload.sections.len(),
                        chars = payload.total_chars,
                        "📤 context extracted"
                    );
                    if reply.send(payload).is_err() {
                        warn!(target: "engram", "context reply channel dropped");
                    }
                }

                EngramMsg::Shutdown => {
                    info!(target: "engram", "🛑 Engram shutting down — memories retained");
                    break;
                }
            }
        }

        info!(target: "engram", "💀 Engram stopped");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Public handle
// ─────────────────────────────────────────────────────────────────────────────

/// A cheap, cloneable handle to the [`Engram`] actor.
///
/// Pass this to any pipeline stage that needs to read or write memory.
/// All operations are fully async and non-blocking. `EngramHandle` is a
/// lightweight, cloneable reference to the single-session memory actor.
///
/// # Usage
/// ```rust,ignore
/// use vesper::memory::{
///     memory_node::EngramHandle,
///     modality::NeuralImpression,
///     context_query::ContextQuery,
/// };
///
/// // Ingest (fire-and-forget)
/// handle.ingest(NeuralImpression::UserTranscript("Hello".into())).await;
///
/// // Extract context before LLM call
/// let query = ContextQuery {
///     current_turn: Some("What's the weather?".into()),
///     ..ContextQuery::default()
/// };
/// let payload = handle.extract_context(query).await;
/// let prompt = payload.render();
/// ```
#[derive(Clone, Debug)]
pub struct EngramHandle {
    tx: mpsc::Sender<EngramMsg>,
}

impl EngramHandle {
    /// Ingest a [`NeuralImpression`].  Fire-and-forget.
    pub async fn ingest(&self, impression: NeuralImpression) {
        if self.tx.send(EngramMsg::Ingest(impression)).await.is_err() {
            warn!(target: "engram", "ingest dropped — actor is gone");
        }
    }

    /// Extract a structured [`ContextPayload`].  Awaits the actor's reply.
    ///
    /// Returns an empty payload if the actor is gone.
    pub async fn extract_context(&self, query: ContextQuery) -> ContextPayload {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.tx
            .send(EngramMsg::ExtractContext { query, reply: reply_tx })
            .await
            .is_err()
        {
            warn!(target: "engram", "extract_context dropped — actor is gone");
            return ContextPayload::empty();
        }
        reply_rx.await.unwrap_or_else(|_| {
            warn!(target: "engram", "extract_context reply dropped");
            ContextPayload::empty()
        })
    }

    /// Compose the full layered context for `mode` + `current_turn`. Awaits the
    /// actor's reply; returns an empty string if the actor is gone.
    pub async fn compose(&self, mode: Mode, current_turn: Option<String>) -> String {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(EngramMsg::Compose { mode, current_turn, reply: reply_tx })
            .await
            .is_err()
        {
            warn!(target: "engram", "compose dropped — actor is gone");
            return String::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Request a clean shutdown of the actor.
    pub async fn shutdown(&self) {
        let _ = self.tx.send(EngramMsg::Shutdown).await;
    }

    /// Spawn the [`Engram`] actor with full context-engine wiring.
    pub fn spawn(
        config: EngramConfig,
        recall: Arc<dyn PerfectRecall>,
        constitution: Constitution,
        summarizer: Arc<dyn Summarizer>,
        counter: Arc<dyn TokenCounter>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(config.channel_capacity);
        let node = Engram::new(&config, recall, constitution, summarizer, counter);
        tokio::spawn(node.run(rx));
        Self { tx }
    }

    /// Spawn with [`VoidRecall`] + a default charter + an LLM-free
    /// [`ConcatSummarizer`] — convenience for dev and testing.
    pub fn spawn_void(config: EngramConfig) -> Self {
        Self::spawn(
            config,
            Arc::new(VoidRecall),
            Constitution::default(),
            Arc::new(ConcatSummarizer::new(600)),
            Arc::new(HeuristicCounter),
        )
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{config::EngramConfig, context_query::ContextQuery};

    #[tokio::test]
    async fn compose_includes_directives_history_and_current_turn() {
        let h = EngramHandle::spawn_void(EngramConfig::default());
        h.ingest(NeuralImpression::UserTranscript("hello there".into())).await;
        h.ingest(NeuralImpression::AssistantText("hi, how can I help".into())).await;
        let ctx = h.compose(Mode::Talking, Some("what's the time".into())).await;
        assert!(ctx.contains("<directives>"));
        assert!(ctx.contains("VESPER")); // constitution
        assert!(ctx.contains("hello there")); // working-set history
        assert!(ctx.contains("<current_turn>"));
        assert!(ctx.contains("what's the time"));
        h.shutdown().await;
    }

    /// Regression for the turn-2 echo: the current turn must appear exactly
    /// once, role-prefixed in `<current_turn>`, and NOT be duplicated inside
    /// `<conversation>` (Oracle composes before ingesting the user turn).
    #[tokio::test]
    async fn compose_renders_current_turn_once_with_role() {
        let h = EngramHandle::spawn_void(EngramConfig::default());
        // A prior completed turn lives in history.
        h.ingest(NeuralImpression::UserTranscript("hello there".into())).await;
        h.ingest(NeuralImpression::AssistantText("hi".into())).await;

        // Compose for a NEW turn without ingesting it first (mirrors oracle order).
        let ctx = h.compose(Mode::Talking, Some("what is your name".into())).await;

        // Rendered once, with a user: role, inside <current_turn>.
        let current = ctx
            .split("<current_turn>").nth(1).unwrap_or("")
            .split("</current_turn>").next().unwrap_or("");
        assert!(
            current.contains("user: what is your name"),
            "current turn must carry a `user:` role; got: {current:?}"
        );

        // Must NOT also appear in <conversation> (no double representation).
        let conversation = ctx
            .split("<conversation>").nth(1).unwrap_or("")
            .split("</conversation>").next().unwrap_or("");
        assert!(
            !conversation.contains("what is your name"),
            "current turn must not be duplicated in <conversation>; got: {conversation:?}"
        );
        h.shutdown().await;
    }

    #[tokio::test]
    async fn head_compaction_folds_old_turns_into_rolling_summary() {
        // focused() → working_set_max_turns = 12, head_compact_turns = 4;
        // spawn_void uses the deterministic ConcatSummarizer.
        let h = EngramHandle::spawn_void(EngramConfig::focused());
        for i in 0..14 {
            h.ingest(NeuralImpression::UserTranscript(format!("user line {i}"))).await;
            h.ingest(NeuralImpression::AssistantText(format!("assistant line {i}"))).await;
        }
        let ctx = h.compose(Mode::Talking, Some("now".into())).await;
        assert!(ctx.contains("<rolling_summary>"), "head should be compacted");
        assert!(ctx.contains("[summary of"), "ConcatSummarizer marker present");
        assert!(ctx.contains("user line 13"), "recent tail kept verbatim");
        // The verbatim conversation block holds only the tail; the head (line 0)
        // lives in the rolling summary, not the conversation.
        let conversation = ctx.split("<conversation>").nth(1).unwrap_or("");
        assert!(!conversation.contains("user line 0"), "head should not be verbatim");
        assert!(conversation.contains("user line 4"), "tail begins after the watermark");
        h.shutdown().await;
    }

    #[tokio::test]
    async fn ingest_and_extract_transcript() {
        let handle = EngramHandle::spawn_void(EngramConfig::default());

        handle.ingest(NeuralImpression::UserTranscript("Hello VESPER".into())).await;
        handle.ingest(NeuralImpression::AssistantText("I am always listening.".into())).await;

        let query = ContextQuery {
            recent_transcript_turns: 5,
            recent_assistant_turns:  5,
            include_emotional_context: false,
            include_ambient_sound:     false,
            char_budget:               None,
            current_turn:              Some("What next?".into()),
            ..ContextQuery::default()
        };

        let payload = handle.extract_context(query).await;
        let rendered = payload.render();

        assert!(rendered.contains("Hello VESPER"),           "transcript missing");
        assert!(rendered.contains("I am always listening"), "assistant text missing");
        assert!(rendered.contains("What next?"),            "current turn missing");
    }

    #[tokio::test]
    async fn emotional_context_appears_in_payload() {
        let handle = EngramHandle::spawn_void(EngramConfig::default());

        handle.ingest(NeuralImpression::EmotionalContext("curious and engaged".into())).await;

        let query = ContextQuery {
            include_emotional_context: true,
            include_ambient_sound:     false,
            char_budget:               None,
            ..ContextQuery::default()
        };

        let payload = handle.extract_context(query).await;
        let rendered = payload.render();

        assert!(rendered.contains("curious and engaged"), "emotional state missing");
        assert!(rendered.contains("<emotional_state>"),   "tag missing");
    }

    #[tokio::test]
    async fn unspoken_thoughts_captured() {
        let handle = EngramHandle::spawn_void(EngramConfig::default());

        handle.ingest(NeuralImpression::UnspokenThought(
            "Well, actually the reason for that is—".into()
        )).await;

        let query = ContextQuery {
            recent_unspoken_turns:     2,
            include_emotional_context: false,
            include_ambient_sound:     false,
            char_budget:               None,
            ..ContextQuery::default()
        };

        let payload = handle.extract_context(query).await;
        let rendered = payload.render();

        assert!(rendered.contains("Well, actually"), "unspoken thought missing");
    }

    #[tokio::test]
    async fn char_budget_trims_history() {
        let handle = EngramHandle::spawn_void(EngramConfig::default());

        for i in 0..20 {
            handle.ingest(NeuralImpression::UserTranscript(
                format!("Turn {} user message with some content here", i)
            )).await;
            handle.ingest(NeuralImpression::AssistantText(
                format!("Turn {} assistant response with some content", i)
            )).await;
        }

        let query = ContextQuery {
            recent_transcript_turns:   20,
            recent_assistant_turns:    20,
            include_emotional_context: false,
            include_ambient_sound:     false,
            char_budget:               Some(200), // very tight
            ..ContextQuery::default()
        };

        let payload = handle.extract_context(query).await;
        assert!(
            payload.total_chars <= 250,
            "budget not respected: {} chars", payload.total_chars
        );
    }
}
