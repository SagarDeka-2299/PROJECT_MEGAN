//! # Stage 3+4 — `scribe` — ASR Transcription Loop (+ Text EOU)
//!
//! **SCRIBE — Speech-to-Character Recognition & Inference Back-End.** Turns
//! speech segments into text and decides when a query is ready to think on.
//!
//! In the pipeline, Scribe drains the speech-segment queue,
//! calls the ASR backend, merges partial transcripts, signals the
//! [`Verdict`] when a query is ready, and — when configured — runs a
//! text end-of-turn detector on the rolling transcript and publishes its
//! probability to the Verdict's fast path.
//!
//! ## Role in Pipeline
//! ```text
//! speech_segments ──► scribe_loop ──► query_tx (bounded=1, latest query)
//!                                    ├──► gate_asr_tx (ASR-done signal for AND gate)
//!                                    └──► text_eou_tx (optional, fast-path probability)
//! ```
//!
//! ## Multi-Segment Accumulation
//! If the user pauses mid-sentence, multiple speech segments may arrive before
//! the silence timeout fires. Scribe merges consecutive transcripts
//! (latest partial prepended) matching the Python logic exactly:
//! ```python
//! if self.current_user_query.full():
//!     last_query = self.current_user_query.get_nowait()
//!     text = last_query + text
//! ```
//!
//! [`Verdict`]: crate::stages::verdict

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::config::Spec;
use crate::interrupt::Halt;
use crate::session::events::{emit, SessionEvent, SessionEventTx};
use crate::traits::{SpeechDecoder, TextTurnDetector};

/// Maximum number of past turns kept in the rolling transcript history.
/// livekit/turn-detector trains with up to 6 turns of context.
const MAX_HISTORY_TURNS: usize = 6;

/// Stage 3+4 loop: ASR transcription with partial query accumulation, plus
/// optional text-based end-of-turn detection on the rolling transcript.
///
/// # Arguments
/// * `speech_seg_rx`  — f32 speech segments from [`pulse_loop`]
/// * `query_slot`     — shared single-slot user query (latest-wins, lossless
///   merge). Scribe merges the accumulated transcript into it; [`oracle_loop`]
///   takes it when the gate fires. Replaces the old bounded-1 channel that
///   dropped queries under load.
/// * `gate_asr_tx`    — signals the AND gate that ASR has completed this segment
/// * `text_detector`  — optional text turn detector; when `None`, the text
///   fast-path is disabled and `text_eou_tx` is never updated.
/// * `text_eou_tx`    — optional `watch` sender for `P(end-of-turn)`. Must be
///   `Some` exactly when `text_detector` is `Some`.
/// * `halt`         — shared interrupt bus
/// * `asr`            — injected ASR backend
/// * `config`         — pipeline configuration (used for language + min-chars guard)
///
/// [`pulse_loop`]: crate::stages::pulse::pulse_loop
#[allow(clippy::too_many_arguments)]
pub async fn scribe_loop(
    mut speech_seg_rx: mpsc::Receiver<Vec<f32>>,
    query_slot: Arc<Mutex<Option<String>>>,
    gate_asr_tx: watch::Sender<bool>,
    text_detector: Option<Arc<dyn TextTurnDetector>>,
    text_eou_tx: Option<watch::Sender<f32>>,
    halt: Arc<Halt>,
    asr: Arc<dyn SpeechDecoder>,
    config: Arc<Spec>,
    events_tx: Option<SessionEventTx>,
) {
    info!(target: "scribe", "👁️ Scribe online — watching your lips");

    // Cross-segment accumulation is now held directly in the shared
    // `query_slot`: while Oracle has not yet taken the previous query (slot
    // still `Some`), new segments merge into it; once taken (slot `None`) a new
    // turn begins. This is the lossless `Queue(maxsize=1)` the docs describe.

    // Rolling history of (cleaned) user/assistant turns for the text detector.
    // We only track user turns here; the detector renders alternating roles via
    // its own template renderer. To keep that contract honest we treat each
    // accumulated query as one user turn — past assistant turns aren't yet
    // surfaced from oracle into scribe.
    let mut transcript_history: VecDeque<String> = VecDeque::with_capacity(MAX_HISTORY_TURNS);

    let detector_armed = text_detector.is_some() && text_eou_tx.is_some();
    let text_min_chars = config.text_eou_min_chars;
    let language = config.language.clone();
    let inflight = Arc::new(AtomicBool::new(false));

    // Cache the per-language threshold once — saves a trait call per prediction
    // and gives us a value to ship in the "armed" bootstrap event so the TUI
    // can render the threshold on its lane immediately.
    let cached_threshold: f32 = match (&text_detector, detector_armed) {
        (Some(det), true) => det.threshold(&language),
        _ => 0.0,
    };

    if detector_armed {
        emit(
            &events_tx,
            SessionEvent::TextEouArmed { threshold: cached_threshold },
        );
    }

    loop {
        tokio::select! {
            biased;

            _ = halt.kill_switch.cancelled() => {
                info!(target: "scribe", "🔇 Scribe decommissioned");
                break;
            }

            maybe_seg = speech_seg_rx.recv() => {
                let segment = match maybe_seg {
                    Some(s) => s,
                    None => {
                        info!(target: "scribe", "📵 speech segment stream closed");
                        break;
                    }
                };

                // Signal gate: ASR is busy (not yet done)
                let _ = gate_asr_tx.send(false);
                emit(&events_tx, SessionEvent::AsrBusy(true));

                // Clear any stale end-of-turn probability left over from the
                // previous turn so the fast path can never fire on a leftover
                // value (the audio side already resets to 0.0 on each flush).
                if let Some(tx) = &text_eou_tx {
                    let _ = tx.send(0.0);
                }

                debug!(
                    target: "scribe",
                    samples = segment.len(),
                    "🔤 transcribing segment"
                );

                // Call ASR backend (async, non-blocking)
                let transcript = match asr.transcribe(&segment).await {
                    Ok(Some(t)) => t,
                    Ok(None) => {
                        debug!(target: "scribe", "🔇 segment was silent — skipping");
                        emit(&events_tx, SessionEvent::AsrBusy(false));
                        emit(
                            &events_tx,
                            SessionEvent::Warn(format!(
                                "STT returned no transcript for segment of {} samples",
                                segment.len(),
                            )),
                        );
                        // ASR is idle again even with no output
                        if speech_seg_rx.is_empty() {
                            let _ = gate_asr_tx.send(true);
                        }
                        continue;
                    }
                    Err(e) => {
                        warn!(target: "scribe", "ASR error: {e:#}");
                        emit(&events_tx, SessionEvent::AsrBusy(false));
                        emit(&events_tx, SessionEvent::Error(format!("STT: {e:#}")));
                        if speech_seg_rx.is_empty() {
                            let _ = gate_asr_tx.send(true);
                        }
                        continue;
                    }
                };
                emit(&events_tx, SessionEvent::AsrBusy(false));

                info!(target: "scribe", text = %transcript, "🗣️→🔤 transcription ready");
                emit(&events_tx, SessionEvent::UserTranscript(transcript.clone()));

                // ── Merge into the shared single-slot query (latest-wins) ──
                // If Oracle has not yet taken the previous query (slot still
                // `Some`), we are in the same turn → accumulate. If it took it
                // (slot `None`) → a fresh turn begins. The slot always ends up
                // holding the full, latest query and is never dropped — this is
                // the lossless `Queue(maxsize=1)` the docs describe.
                let (merged, new_turn) = {
                    let mut slot = query_slot.lock().unwrap();
                    let new_turn = slot.is_none();
                    let merged = match slot.take() {
                        Some(prev) => format!("{prev} {transcript}"),
                        None => transcript,
                    };
                    *slot = Some(merged.clone());
                    (merged, new_turn)
                };

                // Track the rolling transcript history for the text detector:
                // push a new entry on a fresh turn, or update the last entry
                // while the current turn is still accumulating across segments.
                if new_turn {
                    if transcript_history.len() == MAX_HISTORY_TURNS {
                        transcript_history.pop_front();
                    }
                    transcript_history.push_back(merged.clone());
                } else if let Some(last) = transcript_history.back_mut() {
                    *last = merged.clone();
                }

                // ── Run text EOU detector on the rolling transcript ───────
                // `transcript_history` already ends with the current `merged`
                // turn (updated just above), so it is the full detector context.
                if detector_armed && merged.trim().chars().count() >= text_min_chars {
                    let turns: Vec<String> = transcript_history.iter().cloned().collect();

                    if let (Some(det), Some(tx)) =
                        (text_detector.clone(), text_eou_tx.clone())
                    {
                        if !inflight.load(Ordering::Acquire) {
                            let lang = language.clone();
                            let inflight_clone = inflight.clone();
                            let events_tx_clone = events_tx.clone();
                            let threshold = cached_threshold;
                            inflight.store(true, Ordering::Release);
                            tokio::spawn(async move {
                                let res = det.predict(&turns, &lang).await;
                                inflight_clone.store(false, Ordering::Release);
                                match res {
                                    Ok(prob) => {
                                        let _ = tx.send(prob);
                                        emit(
                                            &events_tx_clone,
                                            SessionEvent::TextEou { prob, threshold },
                                        );
                                    }
                                    Err(e) => {
                                        warn!(
                                            target: "scribe",
                                            error = %e,
                                            "text EOU detector errored",
                                        );
                                        // Surface to TUI so the user can see
                                        // why the text-EOU lane never moves
                                        // off "🔤 listening".
                                        emit(
                                            &events_tx_clone,
                                            SessionEvent::Warn(format!("text EOU: {e:#}")),
                                        );
                                    }
                                }
                            });
                        }
                    }
                }

                // After processing all pending segments, signal ASR done to AND gate
                if speech_seg_rx.is_empty() {
                    debug!(target: "scribe", "✅ ASR queue drained — signalling gate");
                    let _ = gate_asr_tx.send(true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::watch;

    /// An ASR backend that always reports "silence" (no transcript).
    struct SilentAsr;

    #[async_trait::async_trait]
    impl SpeechDecoder for SilentAsr {
        async fn transcribe(&self, _chunk: &[f32]) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
    }

    /// A silent / noise-only segment (ASR returns `Ok(None)`) must still re-arm
    /// the gate: `gate_asr` has to end up `true` so the slow path can fire the
    /// next turn instead of wedging forever on a stale `false`. It must NOT put
    /// anything in the query slot (no phantom query).
    #[tokio::test]
    async fn silent_segment_rearms_gate() {
        let (seg_tx, seg_rx) = mpsc::channel::<Vec<f32>>(8);
        let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (gate_tx, mut gate_rx) = watch::channel(false);
        let halt = Arc::new(Halt::new());
        let asr: Arc<dyn SpeechDecoder> = Arc::new(SilentAsr);
        let cfg = Arc::new(Spec::default());

        let handle = tokio::spawn(scribe_loop(
            seg_rx,
            slot.clone(),
            gate_tx,
            None,
            None,
            halt.clone(),
            asr,
            cfg,
            None,
        ));

        seg_tx.send(vec![0.0f32; 1600]).await.unwrap();

        // Wait for the gate to settle back to `true`.
        let settled = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                if *gate_rx.borrow_and_update() {
                    break;
                }
                if gate_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;

        assert!(settled.is_ok(), "gate never re-armed after a silent segment");
        assert!(*gate_rx.borrow(), "gate_asr should be true after Ok(None)");
        assert!(
            slot.lock().unwrap().is_none(),
            "a silent segment must not leave a phantom query in the slot"
        );

        halt.decommission();
        let _ = handle.await;
    }

    /// An ASR backend that always returns the same fixed transcript.
    struct FixedAsr(&'static str);

    #[async_trait::async_trait]
    impl SpeechDecoder for FixedAsr {
        async fn transcribe(&self, _chunk: &[f32]) -> anyhow::Result<Option<String>> {
            Ok(Some(self.0.to_string()))
        }
    }

    /// Multiple segments arriving for one turn (Oracle has not taken the slot
    /// yet) must accumulate losslessly into the slot — never overwrite-and-drop.
    /// This is the regression guard for the turn-3 wedge: under load the real
    /// query must always reach the slot in full.
    #[tokio::test]
    async fn multi_segment_accumulates_in_slot_losslessly() {
        let (seg_tx, seg_rx) = mpsc::channel::<Vec<f32>>(8);
        let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (gate_tx, _gate_rx) = watch::channel(false);
        let halt = Arc::new(Halt::new());
        let asr: Arc<dyn SpeechDecoder> = Arc::new(FixedAsr("word"));
        let cfg = Arc::new(Spec::default());

        let handle = tokio::spawn(scribe_loop(
            seg_rx,
            slot.clone(),
            gate_tx,
            None,
            None,
            halt.clone(),
            asr,
            cfg,
            None,
        ));

        // Three segments for the same turn (slot never taken in between).
        for _ in 0..3 {
            seg_tx.send(vec![0.1f32; 1600]).await.unwrap();
        }

        // Wait until the slot has accumulated all three.
        let settled = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                if slot.lock().unwrap().as_deref() == Some("word word word") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;

        assert!(
            settled.is_ok(),
            "slot did not accumulate all 3 segments losslessly; got {:?}",
            slot.lock().unwrap()
        );

        halt.decommission();
        let _ = handle.await;
    }
}
