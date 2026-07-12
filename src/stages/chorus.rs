//! # Stage 8 — `chorus` — TTS Synthesis Loop (with coalescing deque)
//!
//! **CHORUS — Character-to-Harmonic Output & Resynthesis Unit-System.** Takes
//! sentence-sized text chunks from the [`oracle_loop`] and converts them to
//! audio via the injected [`SpeechSynth`] backend.
//!
//! ## Coalescing TTS Queue (no segment may be missed)
//! The loop holds a **`VecDeque<String>`**. While a TTS call is in flight,
//! short sentences arriving back-to-back are *coalesced* onto the back of
//! the deque as long as `back.len() + 1 + new.len() <= tts_max_segment_chars`.
//! When the in-flight synth finishes, the next `pop_front` either picks a
//! single small sentence (low latency) or a coalesced one (fewer TTS calls,
//! smoother prosody). Sentences only break on punctuation upstream
//! ([`crate::audio::Clause`]; `. ! ? ; ,`), so coalescing always
//! preserves clause/sentence boundaries.
//!
//! ## Role in Pipeline
//! ```text
//! text_tx ──► chorus_loop ──► audio_out_tx (i16 bytes) ──► echo_loop
//!                  ↑                       │
//!         halt.barge_in (abort + capture as UnspokenThought)
//! ```
//!
//! ## Barge-in (zero silent drops)
//! When `halt.barge_in` fires, every pending segment is captured as
//! [`NeuralImpression::UnspokenThought`] via the shared
//! [`EngramHandle`] (matching how [`oracle_loop`] captures its
//! own partial output). The TUI also receives a `Warn` event reporting
//! the count of dropped segments so the user can see they weren't lost.
//!
//! ## Back-Pressure
//! `audio_out_tx` is a **bounded** channel (capacity = `config.audio_out_queue_capacity`).
//! If the playback queue fills up (slow client network), `chorus_loop` naturally
//! blocks on `send()` — no unbounded memory growth.
//! (ARCHITECTURE.md §7.6)
//!
//! ## Resampling
//! If `tts_sample_rate_hz != output_sample_rate_hz`, the f32 samples are
//! linearly resampled before conversion to i16 bytes.  For now this is a
//! simple placeholder; production code should use `rubato` or `dasp`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::audio::wave::f32_to_i16_bytes;
use crate::config::Spec;
use crate::interrupt::Halt;
use crate::memory::{memory_node::EngramHandle, modality::NeuralImpression};
use crate::session::events::{emit, SessionEvent, SessionEventTx, Phase};
use crate::traits::SpeechSynth;

/// How long the text queue must stay empty after a reply before we
/// declare the assistant "done speaking" and emit `State(Listening)`.
/// Set just long enough that the gap between sentences inside one reply
/// doesn't trigger a false Listening flicker.
const IDLE_AFTER_SPEAKING: Duration = Duration::from_millis(600);

/// Type alias for the in-flight TTS future's return type.
type SynthResult = anyhow::Result<Vec<f32>>;

/// Stage 8 loop: TTS synthesis with barge-in, back-pressure, and a
/// coalescing deque so back-to-back short sentences become a single
/// `synthesize()` call.
///
/// # Arguments
/// * `text_rx`      — receives sentence strings from [`oracle_loop`]
/// * `audio_out_tx` — sends i16 PCM byte chunks to [`echo_loop`] (bounded)
/// * `halt`       — shared interrupt bus
/// * `tts`          — injected TTS backend
/// * `memory`       — Engram handle for capturing dropped segments on barge-in
/// * `config`       — pipeline configuration (sample rates, chunk sizes, `tts_max_segment_chars`)
///
/// [`oracle_loop`]: crate::stages::oracle::oracle_loop
/// [`echo_loop`]: crate::stages::echo::echo_loop
#[allow(clippy::too_many_arguments)]
pub async fn chorus_loop(
    mut text_rx: mpsc::Receiver<String>,
    audio_out_tx: mpsc::Sender<Vec<u8>>,
    halt: Arc<Halt>,
    tts: Arc<dyn SpeechSynth>,
    memory: EngramHandle,
    config: Arc<Spec>,
    events_tx: Option<SessionEventTx>,
) {
    info!(target: "chorus", "🎤 Chorus online — VESPER's voice is ready");

    let max_chars = config.tts_max_segment_chars;

    // The coalescing queue. Sentences arriving while TTS is busy pile up
    // here; merge-into-back happens in `coalesce_or_push`.
    let mut deque: VecDeque<String> = VecDeque::new();

    // The currently-synthesising task (if any), and the text it's working
    // on (kept separately so we can capture it as UnspokenThought on
    // barge-in even after the JoinHandle is aborted).
    let mut inflight: Option<JoinHandle<SynthResult>> = None;
    let mut inflight_text: Option<String> = None;

    let mut speaking = false;
    let mut idle_deadline: Option<Instant> = None;
    let mut sentence_idx: usize = 0;
    let mut text_closed = false;

    loop {
        // ── Scheduling step: if TTS is idle and deque non-empty, start ──
        if inflight.is_none() {
            if let Some(text) = deque.pop_front() {
                sentence_idx += 1;
                let chars = text.chars().count();
                emit(&events_tx, SessionEvent::TtsActive { sentence_idx, chars });

                if !speaking {
                    emit(&events_tx, SessionEvent::State(Phase::Speaking));
                    speaking = true;
                }
                idle_deadline = None;

                let tts_clone = tts.clone();
                let text_clone = text.clone();
                debug!(target: "chorus", sentence_idx, chars, "🎙️ synthesising");
                inflight = Some(tokio::spawn(async move {
                    tts_clone.synthesize(&text_clone).await
                }));
                inflight_text = Some(text);
            }
        }

        // ── Exit condition: input closed + nothing pending + nothing running ──
        if text_closed && deque.is_empty() && inflight.is_none() {
            info!(target: "chorus", "📵 text stream closed and queue drained");
            break;
        }

        tokio::select! {
            biased;

            _ = halt.kill_switch.cancelled() => {
                info!(target: "chorus", "🔇 Chorus decommissioned");
                if let Some(h) = inflight.take() { h.abort(); }
                break;
            }

            // ── Barge-in: capture everything pending as UnspokenThought ──
            _ = halt.barge_in.notified() => {
                info!(target: "chorus", "⚡ BARGE-IN — capturing pending TTS segments as UnspokenThought");

                // First drain any extra segments still in text_rx so we
                // don't lose late arrivals raced with the barge-in.
                while let Ok(extra) = text_rx.try_recv() {
                    coalesce_or_push(&mut deque, extra, max_chars);
                }

                // Abort the in-flight synth (its result will be discarded).
                if let Some(h) = inflight.take() { h.abort(); }

                let mut dropped: usize = 0;
                if let Some(t) = inflight_text.take() {
                    if !t.trim().is_empty() {
                        memory.ingest(NeuralImpression::UnspokenThought(t)).await;
                        dropped += 1;
                    }
                }
                for seg in deque.drain(..) {
                    if !seg.trim().is_empty() {
                        memory.ingest(NeuralImpression::UnspokenThought(seg)).await;
                        dropped += 1;
                    }
                }

                if dropped > 0 {
                    emit(&events_tx, SessionEvent::Warn(format!(
                        "barge-in dropped {dropped} TTS segment(s) → captured as UnspokenThought"
                    )));
                }

                if speaking {
                    emit(&events_tx, SessionEvent::State(Phase::Listening));
                }
                speaking = false;
                idle_deadline = None;
                continue;
            }

            // ── Idle-after-speaking: drop to Listening if nothing's happening ──
            _ = async {
                if let Some(d) = idle_deadline {
                    tokio::time::sleep_until(d).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if speaking && idle_deadline.is_some() && inflight.is_none() && deque.is_empty() => {
                emit(&events_tx, SessionEvent::State(Phase::Listening));
                speaking = false;
                idle_deadline = None;
                continue;
            }

            // ── New text from oracle ──
            maybe_text = text_rx.recv(), if !text_closed => {
                match maybe_text {
                    Some(new_seg) => {
                        coalesce_or_push(&mut deque, new_seg, max_chars);
                        // Burst-drain anything else immediately available so
                        // a flood of tiny sentences ("yes." "ok." "fine.")
                        // gets coalesced into one TTS call.
                        while let Ok(extra) = text_rx.try_recv() {
                            coalesce_or_push(&mut deque, extra, max_chars);
                        }
                    }
                    None => {
                        debug!(target: "chorus", "text stream closed; finishing queue");
                        text_closed = true;
                    }
                }
            }

            // ── In-flight synth completed ──
            result = async {
                match inflight.as_mut() {
                    Some(h) => h.await,
                    None => std::future::pending().await,
                }
            }, if inflight.is_some() => {
                inflight = None;
                let synth_text = inflight_text.take();

                let samples = match result {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        warn!(target: "chorus", "TTS error: {e:#}");
                        emit(&events_tx, SessionEvent::Error(format!("TTS: {e:#}")));
                        idle_deadline = Some(Instant::now() + IDLE_AFTER_SPEAKING);
                        continue;
                    }
                    Err(je) if je.is_cancelled() => {
                        // Aborted by barge-in. The barge_in arm already
                        // captured the text as UnspokenThought.
                        idle_deadline = Some(Instant::now() + IDLE_AFTER_SPEAKING);
                        continue;
                    }
                    Err(je) => {
                        warn!(target: "chorus", "TTS join error: {je}");
                        emit(&events_tx, SessionEvent::Error(format!("TTS join: {je}")));
                        idle_deadline = Some(Instant::now() + IDLE_AFTER_SPEAKING);
                        continue;
                    }
                };

                emit(
                    &events_tx,
                    SessionEvent::TtsSynthesized { sentence_idx, samples: samples.len() },
                );

                if samples.is_empty() {
                    let text_owned = synth_text.unwrap_or_default();
                    let chars = text_owned.chars().count();
                    let preview: String = if chars > 60 {
                        format!("{}…", text_owned.chars().take(60).collect::<String>())
                    } else {
                        text_owned.clone()
                    };
                    warn!(
                        target: "chorus",
                        sentence_idx,
                        text = %preview,
                        "🤐 TTS returned zero samples — dropping sentence"
                    );
                    emit(
                        &events_tx,
                        SessionEvent::Warn(format!(
                            "TTS returned zero samples for sentence {sentence_idx} ({chars} chars): \"{preview}\""
                        )),
                    );
                    // Don't drop on the floor: capture as UnspokenThought
                    // so the LLM knows it never actually got spoken.
                    if !text_owned.trim().is_empty() {
                        memory.ingest(NeuralImpression::UnspokenThought(text_owned)).await;
                    }
                    idle_deadline = Some(Instant::now() + IDLE_AFTER_SPEAKING);
                    continue;
                }

                // ── Optional resampling (placeholder identity) ──
                let resampled = if config.tts_sample_rate_hz != config.output_sample_rate_hz {
                    warn!(
                        target: "chorus",
                        tts_rate = config.tts_sample_rate_hz,
                        out_rate = config.output_sample_rate_hz,
                        "⚠️ sample rate mismatch — stub resampling (identity for now)"
                    );
                    samples
                } else {
                    samples
                };

                let pcm_bytes = f32_to_i16_bytes(&resampled);

                if audio_out_tx.send(pcm_bytes).await.is_err() {
                    warn!(target: "chorus", "audio output channel closed");
                    break;
                }

                debug!(target: "chorus", "✅ sentence audio enqueued");
                idle_deadline = Some(Instant::now() + IDLE_AFTER_SPEAKING);
            }
        }
    }
}

/// Append `new_seg` to the deque, coalescing onto `deque.back_mut()` when
/// the merged length would still fit inside `max_chars`. Otherwise push it
/// as a separate entry.
///
/// The merge uses a single ASCII space as separator. Since the producer
/// ([`crate::audio::Clause`]) only emits at `. ! ? ; ,` boundaries (or
/// at a hard word-boundary cap), the merged string always has clean clause
/// separators — e.g. `"Hello."` + `"World!"` → `"Hello. World!"`.
pub(crate) fn coalesce_or_push(deque: &mut VecDeque<String>, new_seg: String, max_chars: usize) {
    let trimmed = new_seg.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(back) = deque.back_mut() {
        // +1 for the single-space separator.
        if back.len() + 1 + trimmed.len() <= max_chars {
            back.push(' ');
            back.push_str(trimmed);
            return;
        }
    }
    deque.push_back(trimmed.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_pushes_into_empty_deque() {
        let mut d: VecDeque<String> = VecDeque::new();
        coalesce_or_push(&mut d, "Hello.".into(), 100);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0], "Hello.");
    }

    #[test]
    fn coalesce_merges_when_fits() {
        let mut d: VecDeque<String> = VecDeque::new();
        d.push_back("Hello.".into());
        coalesce_or_push(&mut d, "World!".into(), 100);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0], "Hello. World!");
    }

    #[test]
    fn coalesce_pushes_separate_when_doesnt_fit() {
        let mut d: VecDeque<String> = VecDeque::new();
        d.push_back("a".repeat(50));
        coalesce_or_push(&mut d, "b".repeat(50), 80);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].len(), 50);
        assert_eq!(d[1].len(), 50);
    }

    #[test]
    fn coalesce_respects_exact_max() {
        let mut d: VecDeque<String> = VecDeque::new();
        d.push_back("a".repeat(49));
        // 49 + 1 (space) + 50 = 100 — should merge.
        coalesce_or_push(&mut d, "b".repeat(50), 100);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].len(), 100);
    }

    #[test]
    fn coalesce_skips_empty_and_whitespace() {
        let mut d: VecDeque<String> = VecDeque::new();
        coalesce_or_push(&mut d, "".into(), 100);
        coalesce_or_push(&mut d, "   ".into(), 100);
        assert!(d.is_empty());
    }

    #[test]
    fn coalesce_trims_input() {
        let mut d: VecDeque<String> = VecDeque::new();
        coalesce_or_push(&mut d, "  Hi.  ".into(), 100);
        assert_eq!(d[0], "Hi.");
    }
}
