//! # Stage 9 — `echo` — Playback Output Loop
//!
//! **ECHO — Egress Conversion & Handoff Output.** The final stage: the point
//! where synthesized audio leaves the pipeline and reaches the client. In a real
//! deployment this loop streams i16 PCM bytes to the client WebSocket / WebRTC sink.
//!
//! In this crate, `echo_loop` is deliberately thin: it forwards
//! audio bytes from the jitter buffer channel to whatever output sink the
//! caller provides (a `mpsc::Sender<Vec<u8>>` exposed on `NexusSession`).
//!
//! ## Role in Pipeline
//! ```text
//! audio_out_tx (from chorus) ──► echo_loop ──► output_tx (to caller / WS sink)
//! ```
//!
//! ## Jitter Buffer
//! The bounded `audio_out_tx` channel serves as the jitter buffer.
//! `echo_loop` drains it at whatever rate the caller can accept.
//! Natural back-pressure propagates upstream to `chorus_loop`.

use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::interrupt::Halt;
use crate::session::events::{emit, SessionEvent, SessionEventTx};

/// Stage 9 loop: forward buffered audio chunks to the output sink.
///
/// # Arguments
/// * `audio_in_rx`  — receives i16 PCM byte chunks from [`chorus_loop`]
/// * `output_tx`    — caller-provided sink (e.g. WebSocket frame sender)
/// * `halt`       — shared interrupt bus
///
/// [`chorus_loop`]: crate::stages::chorus::chorus_loop
pub async fn echo_loop(
    mut audio_in_rx: mpsc::Receiver<Vec<u8>>,
    output_tx: mpsc::Sender<Vec<u8>>,
    halt: Arc<Halt>,
    events_tx: Option<SessionEventTx>,
) {
    info!(target: "echo", "🔊 Echo loop active — VESPER speaks");

    // Lifetime-of-session byte counter so the TUI can show "is any audio
    // actually reaching the speaker sink at all?". Resets on session.
    let mut total_bytes: u64 = 0;

    loop {
        tokio::select! {
            biased;

            _ = halt.kill_switch.cancelled() => {
                info!(target: "echo", "🔇 Echo decommissioned");
                break;
            }

            // Diagram: handle_interruption → on_interrupt_clear_speech →
            // playback queue. Drain any audio that hasn't been forwarded
            // to the output sink yet so the user doesn't hear a tail of
            // the previous reply after they've interrupted it.
            _ = halt.barge_in.notified() => {
                let mut drained = 0;
                while audio_in_rx.try_recv().is_ok() { drained += 1; }
                info!(target: "echo", drained, "⚡ BARGE-IN — drained playback queue");
                continue;
            }

            maybe_chunk = audio_in_rx.recv() => {
                let chunk = match maybe_chunk {
                    Some(c) => c,
                    None => {
                        info!(target: "echo", "📵 audio stream ended");
                        break;
                    }
                };

                let bytes = chunk.len();
                debug!(
                    target: "echo",
                    bytes,
                    "🎵 forwarding audio chunk"
                );

                if output_tx.send(chunk).await.is_err() {
                    warn!(target: "echo", "output sink closed — stopping Echo");
                    break;
                }
                total_bytes = total_bytes.saturating_add(bytes as u64);
                emit(
                    &events_tx,
                    SessionEvent::PlaybackQueued { bytes, total_so_far: total_bytes },
                );
            }
        }
    }

    info!(target: "echo", "🔕 Echo silent");
}
