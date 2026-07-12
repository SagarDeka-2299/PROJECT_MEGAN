//! # Stage 5 — `verdict` — Fast-Path / Slow-Path Gate
//!
//! **VERDICT — Voice End-of-turn Resolution & Dialogue-Initiation Controller.**
//! The endpoint decision gate: the precise logical condition that must hold
//! before the agent starts thinking. It fires the LLM via one of two routes:
//!
//! - **Slow path (always available):** ASR queue drained AND silence-timer
//!   expired. This is the original behaviour — works without any detector.
//! - **Fast path (when detectors configured):** ASR queue drained AND the
//!   audio detector and text detector *both* agree above their thresholds.
//!   This bypasses the silence timer, giving immediate turn handoff when
//!   prosody and lexicon both say the user is done.
//!
//! ## Role in Pipeline
//! ```text
//! gate_asr_rx   (ASR done)        ──┐
//! gate_timer_rx (silence timeout) ──┤
//! audio_eou_rx  (audio P[eou])    ──┼──► verdict_loop ──► brain_notify
//! text_eou_rx   (text  P[eou])    ──┘
//! ```

use std::sync::Arc;

use tokio::sync::{watch, Notify};
use tracing::{debug, info};

use crate::interrupt::Halt;
use crate::session::events::{emit, GatePath, SessionEvent, SessionEventTx};

/// Stage 5 loop: ASR-done + (silence-timer OR (audio+text EOU agreement)) →
/// fire the Brain.
///
/// # Arguments
/// * `gate_asr_rx`     — `true` when ASR queue is empty
/// * `gate_timer_rx`   — `true` when silence timer has fired
/// * `audio_eou_rx`    — latest `P(end-of-turn)` from the audio detector
///   (always present; defaults to 0.0 when no detector is configured, which
///   safely never triggers the fast path)
/// * `text_eou_rx`     — latest `P(end-of-turn)` from the text detector
/// * `audio_threshold` — audio fast-path threshold (from `Spec`)
/// * `text_threshold`  — text fast-path threshold (from `TextTurnDetector::threshold`)
/// * `brain_notify`    — `Notify` that wakes the [`oracle_loop`]
/// * `halt`          — shared interrupt bus
///
/// When the gate fires, it:
/// 1. Calls `brain_notify.notify_one()`.
/// 2. Resets internal flags and the Halt barge-in (fresh turn).
///
/// [`oracle_loop`]: crate::stages::oracle::oracle_loop
#[allow(clippy::too_many_arguments)]
pub async fn verdict_loop(
    mut gate_asr_rx: watch::Receiver<bool>,
    mut gate_timer_rx: watch::Receiver<bool>,
    mut audio_eou_rx: watch::Receiver<f32>,
    mut text_eou_rx: watch::Receiver<f32>,
    audio_threshold: f32,
    text_threshold: f32,
    brain_notify: Arc<Notify>,
    halt: Arc<Halt>,
    events_tx: Option<SessionEventTx>,
) {
    info!(
        target: "verdict",
        audio_threshold,
        text_threshold,
        "🔒 Verdict armed — slow path always; fast path when ASR done + audio≥t + text≥t"
    );

    let mut asr_done: bool = *gate_asr_rx.borrow();
    let mut timer_done: bool = *gate_timer_rx.borrow();
    let mut audio_prob: f32 = *audio_eou_rx.borrow();
    let mut text_prob: f32 = *text_eou_rx.borrow();

    loop {
        // Evaluate firing conditions on every state transition.
        let slow_path = asr_done && timer_done;
        let fast_path =
            asr_done && audio_prob >= audio_threshold && text_prob >= text_threshold;

        if slow_path || fast_path {
            let path_enum = if fast_path && !slow_path {
                GatePath::Fast
            } else if slow_path && !fast_path {
                GatePath::Slow
            } else {
                GatePath::Both
            };
            info!(
                target: "verdict",
                path = path_enum.label(),
                audio_prob,
                text_prob,
                "🟢 Verdict FIRES — triggering Brain"
            );
            emit(&events_tx, SessionEvent::GateFired { path: path_enum });
            brain_notify.notify_one();
            halt.reset_barge_in();

            // Consume the trigger so we don't immediately re-fire on the
            // same edge. The next user turn re-arms via the upstream loops.
            asr_done = false;
            timer_done = false;
            audio_prob = 0.0;
            text_prob = 0.0;
        }

        tokio::select! {
            biased;

            _ = halt.kill_switch.cancelled() => {
                info!(target: "verdict", "🔇 Verdict decommissioned");
                break;
            }

            result = gate_asr_rx.changed() => {
                if result.is_err() { break; }
                asr_done = *gate_asr_rx.borrow();
                if asr_done {
                    debug!(target: "verdict", "✅ ASR done");
                } else {
                    debug!(target: "verdict", "🔄 ASR busy");
                }
            }

            result = gate_timer_rx.changed() => {
                if result.is_err() { break; }
                timer_done = *gate_timer_rx.borrow();
                if timer_done {
                    debug!(target: "verdict", "⏱️ timer done");
                }
            }

            result = audio_eou_rx.changed() => {
                if result.is_err() { break; }
                audio_prob = *audio_eou_rx.borrow();
                debug!(target: "verdict", audio_prob, "🎧 audio EOU update");
            }

            result = text_eou_rx.changed() => {
                if result.is_err() { break; }
                text_prob = *text_eou_rx.borrow();
                debug!(target: "verdict", text_prob, "🔤 text EOU update");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::watch;

    /// The slow path (`asr_done && timer_done`) fires the brain exactly once per
    /// edge: once both signals are high it triggers, then resets its flags so it
    /// cannot re-fire without a fresh edge.
    #[tokio::test]
    async fn slow_path_fires_exactly_once_per_edge() {
        let (asr_tx, asr_rx) = watch::channel(false);
        let (timer_tx, timer_rx) = watch::channel(false);
        let (_aeou_tx, aeou_rx) = watch::channel(0.0f32);
        let (_teou_tx, teou_rx) = watch::channel(0.0f32);
        let brain = Arc::new(Notify::new());
        let halt = Arc::new(Halt::new());

        let handle = tokio::spawn(verdict_loop(
            asr_rx,
            timer_rx,
            aeou_rx,
            teou_rx,
            f32::INFINITY, // fast path disabled
            f32::INFINITY,
            brain.clone(),
            halt.clone(),
            None,
        ));

        // Nothing high yet → no fire.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), brain.notified())
                .await
                .is_err(),
            "gate fired before any signal was high"
        );

        // Raise both slow-path signals → exactly one fire.
        asr_tx.send(true).unwrap();
        timer_tx.send(true).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(500), brain.notified())
                .await
                .is_ok(),
            "gate did not fire when asr_done && timer_done"
        );

        // No new edge → must not re-fire on the same high values.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), brain.notified())
                .await
                .is_err(),
            "gate double-fired on a single edge"
        );

        halt.decommission();
        let _ = handle.await;
    }
}
