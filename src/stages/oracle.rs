//! # Stage 7 — `oracle` — LLM Thinking Loop
//!
//! **ORACLE — Online Reasoning And Conversational Language Engine.** The
//! generative core that turns a user query plus assembled context into a spoken
//! reply. It is a single async Tokio task that:
//!
//! 1. Waits for the [`Verdict`] to fire (`brain_notify.notified()`)
//! 2. Reads the current query from `query_rx`
//! 3. Builds the full context from the [`EngramHandle`]
//! 4. Streams LLM tokens through [`Clause`] into sentence chunks
//! 5. Sends complete sentences to `text_tx` for the TTS stage
//! 6. Races the LLM stream against the barge-in signal
//! 7. On barge-in: aborts the stream, captures partial thought → memory,
//!    flushes `text_tx`
//!
//! ## Role in Pipeline
//! ```text
//! brain_notify ──► oracle_loop ──► text_tx (sentences) ──► chorus_loop
//!      ↑                   ↑
//! verdict     halt.barge_in (cancels stream)
//! ```
//!
//! [`Verdict`]: crate::stages::verdict
//! [`EngramHandle`]: crate::memory::memory_node::EngramHandle
//! [`Clause`]: crate::audio::Clause

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use tokio::sync::{mpsc, Notify};
use tracing::{debug, info, warn};

use crate::audio::Clause;
use crate::config::Spec;
use crate::interrupt::Halt;
use crate::memory::{
    directive::Mode,
    memory_node::EngramHandle,
    modality::NeuralImpression,
};
use crate::session::events::{emit, SessionEvent, SessionEventTx, Phase};
use crate::traits::ThinkingEngine;

/// Stage 7 loop: LLM token streaming with barge-in cancellation.
///
/// # Arguments
/// * `brain_notify`   — woken by [`verdict_loop`] when AND gate fires
/// * `query_slot`     — shared single-slot user query; taken atomically on each
///   gate fire. An empty slot means a phantom/silent fire → skipped.
/// * `text_tx`        — sends complete sentences to [`chorus_loop`]
/// * `halt`         — shared interrupt bus (barge-in + kill_switch)
/// * `llm`            — injected LLM backend
/// * `memory`         — shared memory node handle (multi-modal context store)
/// * `config`         — pipeline configuration
///
/// [`verdict_loop`]: crate::stages::verdict::verdict_loop
/// [`chorus_loop`]: crate::stages::chorus::chorus_loop
#[allow(clippy::too_many_arguments)]
pub async fn oracle_loop(
    brain_notify: Arc<Notify>,
    query_slot: Arc<Mutex<Option<String>>>,
    text_tx: mpsc::Sender<String>,
    halt: Arc<Halt>,
    llm: Arc<dyn ThinkingEngine>,
    memory: EngramHandle,
    config: Arc<Spec>,
    events_tx: Option<SessionEventTx>,
) {
    info!(target: "oracle", "🧠 Oracle online — VESPER is thinking");

    loop {
        // ── Wait for the AND gate to fire ──────────────────────────────────
        tokio::select! {
            biased;
            _ = halt.kill_switch.cancelled() => {
                info!(target: "oracle", "🔇 Oracle decommissioned");
                break;
            }
            _ = brain_notify.notified() => {}
        }

        // ── Take the query slot ────────────────────────────────────────────
        // An empty slot is a benign edge case: a silent / phantom gate fire
        // (e.g. ASR returned Ok(None) and only re-armed `gate_asr`) leaves the
        // slot empty. We simply skip — the slot/gate re-arm on the next turn.
        // Taking atomically (`.take()`) couples the payload to this fire and
        // guarantees a later phantom fire can't re-process the same query.
        let query = match query_slot.lock().unwrap().take() {
            Some(q) => q,
            None => {
                debug!(
                    target: "oracle",
                    "no query in slot after brain_notify — silent turn, skipping (gate self-rearms)"
                );
                continue;
            }
        };

        info!(target: "oracle", query = %query, "💭 thinking...");
        emit(&events_tx, SessionEvent::State(Phase::Thinking));

        // ── Compose the layered context (directives + memory + tools + turn) ──
        // Compose FIRST, while the working-set history does NOT yet contain this
        // turn. The current turn is supplied via `current_turn` and rendered
        // exactly once (with a `user:` role). Ingesting the user turn *before*
        // composing duplicated it (once in <conversation>, once raw in
        // <current_turn>), which nudged a small local LLM into echoing the
        // question back. Talking mode → speakable-output directive.
        let context = memory.compose(Mode::Talking, Some(query.clone())).await;
        debug!(target: "oracle", chars = context.len(), "📚 context composed");

        // ── Record the user turn in Engram (after compose, so it lands in the
        // working-set history for the NEXT turn, not the current prompt). ──
        memory.ingest(NeuralImpression::UserTranscript(query.clone())).await;

        // ── Launch LLM stream ──────────────────────────────────────────────
        let stream_result = llm.generate(&crate::traits::ChatPrompt::single("", context)).await;
        let mut token_stream = match stream_result {
            Ok(s) => s,
            Err(e) => {
                warn!(target: "oracle", "LLM error: {e:#}");
                emit(&events_tx, SessionEvent::Error(format!("LLM: {e:#}")));
                continue;
            }
        };
        emit(&events_tx, SessionEvent::LlmStreaming(true));
        let mut token_count: usize = 0;

        let mut clause = Clause::new(
            config.str_accumulator_min_len,
            config.str_accumulator_max_len,
        );
        let mut full_response = String::new();

        // ── Stream tokens, racing against barge-in ─────────────────────────
        'streaming: loop {
            tokio::select! {
                biased;

                // Barge-in: user started talking — abort generation
                _ = halt.barge_in.notified() => {
                    info!(target: "oracle", "⚡ BARGE-IN — aborting LLM stream");
                    emit(&events_tx, SessionEvent::LlmStreaming(false));
                    emit(&events_tx, SessionEvent::LlmTokenCount(token_count));
                    emit(&events_tx, SessionEvent::BargeIn);
                    // Flush Clause remainder — capture as UnspokenThought
                    if let Some(partial) = clause.flush() {
                        if !partial.trim().is_empty() {
                            debug!(
                                target: "oracle",
                                partial = %partial,
                                "💭 capturing unspoken thought"
                            );
                            memory.ingest(NeuralImpression::UnspokenThought(partial)).await;
                        }
                    }
                    break 'streaming;
                }

                // Kill switch
                _ = halt.kill_switch.cancelled() => {
                    info!(target: "oracle", "🔇 Oracle stream killed");
                    return;
                }

                // Next token from LLM
                maybe_token = token_stream.next() => {
                    match maybe_token {
                        None => {
                            // Stream exhausted — flush remaining buffer
                            if let Some(last_sentence) = clause.flush() {
                                debug!(target: "oracle", sentence = %last_sentence, "📤 final sentence");
                                full_response.push_str(&last_sentence);
                                emit(&events_tx, SessionEvent::AssistantSentence(last_sentence.clone()));
                                if text_tx.send(last_sentence).await.is_err() {
                                    warn!(target: "oracle", "text channel closed");
                                }
                            }
                            emit(&events_tx, SessionEvent::LlmStreaming(false));
                            emit(&events_tx, SessionEvent::LlmTokenCount(token_count));
                            break 'streaming;
                        }
                        Some(Err(e)) => {
                            warn!(target: "oracle", "LLM stream error: {e:#}");
                            emit(&events_tx, SessionEvent::Error(format!("LLM: {e:#}")));
                            emit(&events_tx, SessionEvent::LlmStreaming(false));
                            break 'streaming;
                        }
                        Some(Ok(token)) => {
                            debug!(target: "oracle", token = %token, "🔡 token");
                            emit(&events_tx, SessionEvent::AssistantToken(token.clone()));
                            full_response.push_str(&token);
                            token_count += 1;
                            // Throttle: emit the running count every 8 tokens.
                            if token_count % 8 == 0 {
                                emit(&events_tx, SessionEvent::LlmTokenCount(token_count));
                            }

                            // Run token through Clause — may emit 0..N sentences
                            let sentences = clause.push(&token);
                            for sentence in sentences {
                                debug!(target: "oracle", sentence = %sentence, "📤 sentence ready");
                                emit(&events_tx, SessionEvent::AssistantSentence(sentence.clone()));
                                if text_tx.send(sentence).await.is_err() {
                                    warn!(target: "oracle", "text channel closed mid-stream");
                                    emit(&events_tx, SessionEvent::LlmStreaming(false));
                                    break 'streaming;
                                }
                            }
                        }
                    }
                }
            }
        }

        // ── Record assistant turn in Engram ────────────────────────────
        if !full_response.is_empty() {
            memory.ingest(NeuralImpression::AssistantText(full_response)).await;
        }
    }
}
