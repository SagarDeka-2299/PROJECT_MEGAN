//! # Stage 0 — `frame` — input ingestion
//!
//! Raw i16 PCM arrives in arbitrary-sized chunks; Frame re-cuts it into the
//! fixed VAD-sized f32 chunks Pulse expects (Python: `input_to_vad_chunk_accumulator`).

use tokio::sync::mpsc;
use tracing::info;

use crate::audio::{i16_bytes_to_f32, AudioAccumulator};
use crate::stages::{Ctx, Shared};

pub async fn frame_loop(ctx: Ctx, input_rx: Shared<mpsc::UnboundedReceiver<Vec<u8>>>, vad_tx: mpsc::UnboundedSender<Vec<f32>>) {
    let mut input_rx = input_rx.lock().await;
    let mut acc = AudioAccumulator::new(ctx.spec.vad_chunk_bytes());
    info!(target: "frame", "👂 Frame online");
    loop {
        let raw = tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            raw = input_rx.recv() => raw,
        };
        let Some(raw) = raw else {
            // Input closed: flush the zero-padded remainder, then end.
            if let Some(last) = acc.flush() {
                let _ = vad_tx.send(i16_bytes_to_f32(&last));
            }
            break;
        };
        for chunk in acc.push(&raw) {
            if vad_tx.send(i16_bytes_to_f32(&chunk)).is_err() {
                return;
            }
        }
    }
    info!(target: "frame", "🔇 Frame stopped");
}
