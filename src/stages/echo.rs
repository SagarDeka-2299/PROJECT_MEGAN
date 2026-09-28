//! # Stage 9 — `echo` — playback egress
//!
//! **ECHO — Egress Conversion & Handoff Output.** Cuts each synthesized
//! segment into `output_chunk_duration_ms` PCM chunks for the consumer
//! (Python: `tts_speech_output_accumulator`), and records in the turn's
//! [`Ledger`](crate::stages::ledger::Ledger) when each segment becomes audible
//! (real-time pacing + `output_latency_ms`).
//!
//! Output is paced to stay at most `output_lead_ms` ahead of real time, so on
//! a barge-in only that much audio is in flight (the consumer drains it on
//! `SessionEvent::BargeIn`). A barge-in halts playback mid-segment and clears
//! the playback queue at once.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::info;

use crate::audio::{f32_to_i16_bytes, rms};
use crate::events::{Phase, SessionEvent};
use crate::stages::chorus::Segment;
use crate::stages::{Ctx, Shared};

pub struct EchoIo {
    pub seg_rx: Shared<mpsc::Receiver<Segment>>,
    pub output_tx: mpsc::Sender<Vec<u8>>,
}

pub async fn echo_loop(ctx: Ctx, io: EchoIo) {
    let spec = ctx.spec.clone();
    let mut seg_rx = io.seg_rx.lock().await;
    let rate = spec.output_sample_rate_hz as f64;
    let chunk = spec.output_chunk_samples();
    let latency = Duration::from_millis(spec.output_latency_ms as u64);
    let lead = Duration::from_millis(spec.output_lead_ms as u64);
    let mut audible_until = Instant::now();
    let mut epoch_seen = ctx.halt.epoch();
    let mut total: u64 = 0;

    // A current-epoch segment found while clearing the queue.
    let mut held: Option<Segment> = None;

    info!(target: "echo", "🔊 Echo online");
    loop {
        let seg = match held.take() {
            Some(seg) => seg,
            None => tokio::select! {
                biased;
                _ = ctx.halt.killed() => break,
                // Barge-in: nothing scheduled is playing any more, and all
                // queued audio of the interrupted epoch goes.
                _ = ctx.halt.interrupted(epoch_seen) => {
                    epoch_seen = ctx.halt.epoch();
                    audible_until = Instant::now();
                    held = clear(&mut seg_rx, epoch_seen);
                    continue;
                }
                s = seg_rx.recv() => match s { Some(s) => s, None => break },
            },
        };
        if seg.epoch != ctx.halt.epoch() {
            continue;
        }
        if ctx.halt.is_turn_active() {
            ctx.events.phase(Phase::Speaking); // not for a filler between turns
        }

        let start = audible_until.max(Instant::now() + latency);
        let dur = Duration::from_secs_f64(seg.pcm.len() as f64 / rate);
        audible_until = start + dur;
        seg.ledger.scheduled(&seg.text, start, dur);

        for (i, piece) in seg.pcm.chunks(chunk).enumerate() {
            let due = start + Duration::from_secs_f64((i * chunk) as f64 / rate);
            let (bytes, level) = (f32_to_i16_bytes(piece), rms(piece));
            let n = bytes.len();
            tokio::select! {
                biased;
                _ = ctx.halt.killed() => return,
                _ = ctx.halt.interrupted(seg.epoch) => break,
                r = async {
                    tokio::time::sleep_until(due.checked_sub(lead + latency).unwrap_or(due)).await;
                    io.output_tx.send(bytes).await
                } => if r.is_err() { return },
            }
            total += n as u64;
            ctx.events.emit(SessionEvent::PlaybackQueued { bytes: n, total_so_far: total, level });
        }
    }
    info!(target: "echo", "🔇 Echo stopped");
}

/// Drop every queued segment of an older epoch; returns the first one of
/// `epoch` (queued after the barge-in), which must still play.
fn clear(rx: &mut mpsc::Receiver<Segment>, epoch: u64) -> Option<Segment> {
    let mut dropped = 0usize;
    while let Ok(seg) = rx.try_recv() {
        if seg.epoch == epoch {
            return Some(seg);
        }
        dropped += 1;
    }
    tracing::debug!(target: "echo", dropped, "playback queue cleared");
    None
}
