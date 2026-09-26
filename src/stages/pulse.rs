//! # Stage 1+2 — `pulse` — VAD, silence timer, barge-in
//!
//! **PULSE — Perceptual Utterance & Loudness Speech Estimator.** Python's
//! `speech_detector_loop`: classify each chunk, accumulate speech, and fire
//! barge-in the moment the user speaks over an active assistant turn.
//!
//! Speech reaches ASR in segments:
//! - **pause flush** — after `pause_flush_ms` of silence the utterance so far
//!   goes to ASR (and so to the turn judge) *without* ending the turn; if the
//!   user keeps talking, the next segment merges into the same query;
//! - **silence timeout** — after `silence_timeout_ms` the turn ends (slow path);
//! - **forced flush** — an utterance longer than `asr_chunk_duration_ms`.
//!
//! Gate signals it owns:
//! - `pending` (+1 per segment sent to ASR; Scribe does −1 when done), so the
//!   Verdict only fires once every segment of the utterance is transcribed;
//! - `timer` — the silence timeout expired (never set by a pause or forced flush);
//! - `speaking` — the VAD currently hears the user (blocks the fast path).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{debug, info};

use crate::audio::rms;
use crate::events::{Phase, SessionEvent};
use crate::resilience::Vad;
use crate::stages::{Ctx, Heartbeat, Shared};

/// Consecutive VAD failures (~3 s at 30 ms frames) before the session gives up
/// rather than sit deaf.
const MAX_VAD_FAILURES: u32 = 100;

pub struct PulseIo {
    pub vad_rx: Shared<mpsc::Receiver<Vec<f32>>>,
    pub seg_tx: mpsc::Sender<Vec<f32>>,
    pub pending: Arc<watch::Sender<usize>>,
    pub timer: Arc<watch::Sender<bool>>,
    pub speaking: Arc<watch::Sender<bool>>,
}

pub async fn pulse_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: PulseIo, vad: Arc<Vad>) {
    let spec = ctx.spec.clone();
    let mut vad_rx = io.vad_rx.lock().await;
    let silence = Duration::from_millis(spec.silence_timeout_ms);
    let pause = Duration::from_millis(spec.pause_flush_ms);
    let max_samples = spec.asr_chunk_samples();

    let mut speech: Vec<f32> = Vec::with_capacity(max_samples);
    let mut talking = false;
    // Speech arrived since the last flush to ASR / when the current pause began.
    let mut unsent_speech = false;
    let mut pause_since: Option<Instant> = None;
    let mut deadline: Option<Instant> = None;
    let mut vad_failures = 0u32;

    info!(target: "pulse", "🎧 Pulse online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            // Silence timeout → the turn is over.
            _ = sleep_until(deadline), if talking => {
                deadline = None;
                talking = false;
                pause_since = None;
                ctx.events.phase(Phase::Listening);
                if std::mem::take(&mut unsent_speech) {
                    if !send_segment(&io, &mut speech).await {
                        break;
                    }
                } else {
                    speech.clear(); // only trailing silence since the last flush
                }
                let _ = io.timer.send(true);
            }

            chunk = vad_rx.recv() => {
                let Some(chunk) = chunk else {
                    if unsent_speech {
                        send_segment(&io, &mut speech).await;
                    }
                    break;
                };
                let _busy = hb.busy();
                let is_speech = match vad.is_speech(&chunk).await {
                    Ok(v) => {
                        vad_failures = 0;
                        v
                    }
                    Err(e) => {
                        vad_failures += 1;
                        if vad_failures == 1 {
                            ctx.events.emit(SessionEvent::Warn(format!("VAD: {e:#}")));
                        }
                        if vad_failures >= MAX_VAD_FAILURES {
                            ctx.fatal(&format!("VAD failing continuously: {e:#}"));
                            break;
                        }
                        false
                    }
                };
                ctx.events.emit(SessionEvent::VadFrame { is_speech, rms: rms(&chunk) });
                io.speaking.send_if_modified(|s| std::mem::replace(s, is_speech) != is_speech);

                if is_speech {
                    if !talking {
                        ctx.events.phase(Phase::HearingUser);
                    }
                    if ctx.halt.barge_in() {
                        info!(target: "pulse", "⚡ barge-in");
                        ctx.events.emit(SessionEvent::BargeIn);
                        ctx.events.phase(Phase::HearingUser);
                    }
                    talking = true;
                    unsent_speech = true;
                    pause_since = None;
                    deadline = Some(Instant::now() + silence);
                    let room = max_samples - speech.len();
                    speech.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    if speech.len() >= max_samples {
                        // Forced flush of an over-long utterance: ASR gets the
                        // segment but the silence gate is NOT tripped.
                        debug!(target: "pulse", "max segment length reached — forced flush");
                        unsent_speech = false;
                        if !send_segment(&io, &mut speech).await {
                            break;
                        }
                    }
                } else if !talking {
                    speech.clear();
                } else {
                    // Pauses inside an utterance stay in the segment (ASR needs
                    // them to separate words), as in the reference assistant.
                    let room = max_samples - speech.len();
                    speech.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    let since = *pause_since.get_or_insert_with(Instant::now);
                    if unsent_speech && since.elapsed() >= pause {
                        debug!(target: "pulse", "pause flush to ASR");
                        unsent_speech = false;
                        if !send_segment(&io, &mut speech).await {
                            break;
                        }
                    }
                }

                if let Some(d) = deadline {
                    let remaining_ms = d.saturating_duration_since(Instant::now()).as_millis() as u64;
                    ctx.events.emit(SessionEvent::SilenceCountdown { remaining_ms });
                }
            }
        }
    }
    info!(target: "pulse", "🔇 Pulse stopped");
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// Hand the accumulated speech to ASR (counting it as pending first so the
/// gate can never fire before it is transcribed). `false` if ASR is gone.
async fn send_segment(io: &PulseIo, speech: &mut Vec<f32>) -> bool {
    if speech.is_empty() {
        return true;
    }
    io.pending.send_modify(|n| *n += 1);
    let seg = std::mem::replace(speech, Vec::with_capacity(speech.capacity()));
    if io.seg_tx.send(seg).await.is_err() {
        io.pending.send_modify(|n| *n = n.saturating_sub(1));
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Spec;
    use crate::events::Events;
    use crate::interrupt::Halt;
    use crate::stages::shared;
    use crate::traits::EnergyVad;

    type Rig = (Ctx, mpsc::Sender<Vec<f32>>, mpsc::Receiver<Vec<f32>>, PulseIo, watch::Receiver<bool>, Arc<Vad>);

    fn rig(spec: Spec) -> Rig {
        let spec = Arc::new(spec);
        let (events, _rx) = Events::channel(1024);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events);
        let (vad_tx, vad_rx) = mpsc::channel(64);
        let (seg_tx, seg_rx) = mpsc::channel(8);
        let (timer_tx, timer_rx) = watch::channel(false);
        let io = PulseIo {
            vad_rx: shared(vad_rx),
            seg_tx,
            pending: Arc::new(watch::channel(0).0),
            timer: Arc::new(timer_tx),
            speaking: Arc::new(watch::channel(false).0),
        };
        let vad = Arc::new(Vad::new(Arc::new(EnergyVad::default()), &spec));
        (ctx, vad_tx, seg_rx, io, timer_rx, vad)
    }

    #[tokio::test]
    async fn forced_flush_does_not_trip_the_silence_gate() {
        let spec = Spec { asr_chunk_duration_ms: 100, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, timer_rx, vad) = rig(spec);
        let pending = io.pending.subscribe();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad));
        for _ in 0..6 {
            vad_tx.send(vec![0.3; 480]).await.unwrap();
        }
        let seg = tokio::time::timeout(Duration::from_millis(500), seg_rx.recv()).await.unwrap().unwrap();
        assert_eq!(seg.len(), 1_600);
        assert!(!*timer_rx.borrow(), "forced flush must not fire the silence gate");
        assert_eq!(*pending.borrow(), 1);
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn silence_flushes_segment_then_trips_gate() {
        let spec = Spec { silence_timeout_ms: 50, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, mut timer_rx, vad) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad));
        vad_tx.send(vec![0.3; 480]).await.unwrap();
        vad_tx.send(vec![0.0; 480]).await.unwrap();
        let seg = tokio::time::timeout(Duration::from_millis(500), seg_rx.recv()).await.unwrap().unwrap();
        assert_eq!(seg.len(), 960);
        tokio::time::timeout(Duration::from_millis(500), timer_rx.wait_for(|t| *t)).await.unwrap().unwrap();
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn speech_during_active_turn_fires_barge_in_once() {
        let (ctx, vad_tx, _seg_rx, io, _t, vad) = rig(Spec::default());
        ctx.halt.begin_turn();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad));
        for _ in 0..3 {
            vad_tx.send(vec![0.3; 480]).await.unwrap();
        }
        tokio::time::timeout(Duration::from_millis(500), ctx.halt.interrupted(0)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(ctx.halt.epoch(), 1);
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn a_short_pause_sends_speech_to_asr_without_ending_the_turn() {
        let spec = Spec { pause_flush_ms: 40, silence_timeout_ms: 2_000, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, timer_rx, vad) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad));
        vad_tx.send(vec![0.3; 480]).await.unwrap();
        for _ in 0..4 {
            vad_tx.send(vec![0.0; 480]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let seg = tokio::time::timeout(Duration::from_millis(500), seg_rx.recv()).await.unwrap().unwrap();
        assert!(seg.len() >= 960, "speech (and the pause so far) went to ASR");
        assert!(!*timer_rx.borrow(), "a pause flush must not end the turn");
        ctx.halt.decommission();
        h.await.unwrap();
    }
}
