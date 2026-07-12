//! # Stage 0 — `frame` — Input Ingestion
//!
//! **Frame** is VESPER's first sensory interface: raw i16 PCM bytes from the
//! client (WebSocket / WebRTC) arrive in arbitrary-sized chunks and must be
//! normalised into fixed-size chunks before the VAD can process them.
//!
//! ## Role in Pipeline
//! ```text
//! [Client PCM bytes] ──► frame_loop ──► fixed VAD chunks ──► pulse_loop
//! ```
//!
//! ## Rust Mapping
//! - Receives `Vec<u8>` chunks from `input_rx` (unbounded MPSC from WebSocket handler)
//! - Uses [`AudioAccumulator`] to normalise chunk sizes
//! - Sends fixed-size chunks to `vad_chunk_tx`
//! - Exits cleanly when `kill_switch` is cancelled or `input_rx` is closed

use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::audio::AudioAccumulator;
use crate::config::Spec;
use crate::interrupt::Halt;

/// Stage 0 loop: normalise raw PCM bytes into fixed VAD-sized chunks.
///
/// # Arguments
/// * `input_rx`    — receives arbitrary-size raw i16 PCM byte chunks from the client
/// * `vad_chunk_tx` — sends fixed-size chunks to [`pulse_loop`]
/// * `halt`      — shared interrupt bus (used only for kill_switch here)
/// * `config`      — pipeline configuration
///
/// [`pulse_loop`]: crate::stages::pulse::pulse_loop
pub async fn frame_loop(
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    vad_chunk_tx: mpsc::Sender<Vec<u8>>,
    halt: Arc<Halt>,
    config: Arc<Spec>,
) {
    info!(target: "frame", "👂 Frame awakened — awaiting PCM input");

    let mut acc = AudioAccumulator::new(config.vad_chunk_bytes());

    loop {
        tokio::select! {
            // ── Clean shutdown ─────────────────────────────────────────────
            _ = halt.kill_switch.cancelled() => {
                info!(target: "frame", "🔇 Frame decommissioned (KillSwitch)");
                break;
            }

            // ── New audio bytes from client ────────────────────────────────
            maybe_chunk = input_rx.recv() => {
                match maybe_chunk {
                    None => {
                        // Sender dropped — session disconnected
                        info!(target: "frame", "📵 Input stream closed — flushing Frame");
                        // Flush any remaining buffered audio
                        if let Some(final_chunk) = acc.flush() {
                            if vad_chunk_tx.send(final_chunk).await.is_err() {
                                warn!(target: "frame", "VAD channel closed during flush");
                            }
                        }
                        break;
                    }
                    Some(raw_bytes) => {
                        debug!(
                            target: "frame",
                            bytes = raw_bytes.len(),
                            "🎙️ received PCM chunk"
                        );

                        // Push into accumulator; may emit ≥0 full VAD chunks
                        let ready_chunks = acc.push(&raw_bytes);
                        for chunk in ready_chunks {
                            if vad_chunk_tx.send(chunk).await.is_err() {
                                warn!(target: "frame", "VAD channel closed — stopping Frame");
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}
