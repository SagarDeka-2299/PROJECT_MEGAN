//! # Stage 1+2 — `pulse` — VAD, silence timer, barge-in, audio EOU
//!
//! **PULSE — Perceptual Utterance & Loudness Speech Estimator.** Python's
//! `speech_detector_loop`: classify each chunk, accumulate speech, flush the
//! utterance to ASR after `silence_timeout_ms` of silence, and fire barge-in
//! the moment the user speaks over an active assistant turn.
//!
//! **Early flush (fast path).** When the audio end-of-turn model is confident
//! during a pause, the utterance so far goes to ASR *without* tripping the
//! silence timer. Scribe then transcribes and runs the text detector, so the
//! Verdict's fast path can fire before `silence_timeout_ms`. If the user keeps
//! talking instead, the next segment merges into the same query.
//!
//! Gate signals it owns:
//! - `pending` (+1 per segment sent to ASR; Scribe does −1 when done), so the
//!   Verdict only fires once every segment of the utterance is transcribed;
//! - `timer` (silence timeout expired — *not* set by a forced max-length flush);
//! - `audio_eou` (latest audio end-of-turn probability, optional detector).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::audio::rms;
use crate::events::{Phase, SessionEvent};
use crate::resilience::{Eou, Vad};
use crate::stages::{Ctx, Heartbeat, Shared};

/// Consecutive VAD failures (~3 s at 30 ms frames) before the session gives up
/// rather than sit deaf.
const MAX_VAD_FAILURES: u32 = 100;

pub struct PulseIo {
    pub vad_rx: Shared<mpsc::Receiver<Vec<f32>>>,
    pub seg_tx: mpsc::Sender<Vec<f32>>,
    pub pending: Arc<watch::Sender<usize>>,
    pub timer: Arc<watch::Sender<bool>>,
    pub audio_eou: Arc<watch::Sender<f32>>,
}

pub async fn pulse_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: PulseIo, vad: Arc<Vad>, eou: Eou) {
    let spec = ctx.spec.clone();
    let mut vad_rx = io.vad_rx.lock().await;
    let silence = Duration::from_millis(spec.silence_timeout_ms);
    let max_samples = spec.asr_chunk_samples();
    let tail_cap = spec.input_sample_rate_hz as usize * spec.audio_eou_window_ms as usize / 1000;
    let eou_every = Duration::from_millis(spec.audio_eou_run_interval_ms as u64);
    let detector = eou.audio.is_some();
    if detector {
        ctx.events.emit(SessionEvent::AudioEouArmed { threshold: spec.audio_eou_threshold });
    }

    let mut speech: Vec<f32> = Vec::with_capacity(max_samples);
    let mut tail: Vec<f32> = Vec::with_capacity(if detector { tail_cap } else { 0 });
    let mut talking = false;
    // Last frame was speech / speech arrived since the last flush to ASR.
    let (mut last_speech, mut unsent_speech) = (false, false);
    let mut deadline: Option<Instant> = None;
    let mut last_eou: Option<Instant> = None;
    let mut eou_task: JoinSet<anyhow::Result<f32>> = JoinSet::new();
    let mut vad_failures = 0u32;

    info!(target: "pulse", "🎧 Pulse online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            // Silence timeout → the utterance is over.
            _ = sleep_until(deadline), if talking => {
                deadline = None;
                talking = false;
                ctx.events.phase(Phase::Listening);
                if std::mem::take(&mut unsent_speech) {
                    if !send_segment(&io, &mut speech).await {
                        break;
                    }
                } else {
                    speech.clear(); // only trailing silence since an early flush
                }
                let _ = io.timer.send(true);
                tail.clear();
                last_eou = None;
                let _ = io.audio_eou.send(0.0);
            }

            // Audio EOU prediction finished (at most one in flight).
            Some(done) = eou_task.join_next() => match done {
                Ok(Ok(prob)) => {
                    // Confident end of turn during a pause: let ASR + the text
                    // detector start now instead of after the silence timeout.
                    if prob >= spec.audio_eou_threshold && talking && !last_speech && unsent_speech {
                        debug!(target: "pulse", prob, "early flush to ASR (fast path)");
                        unsent_speech = false;
                        if !send_segment(&io, &mut speech).await {
                            break;
                        }
                    }
                    let _ = io.audio_eou.send(prob);
                    ctx.events.emit(SessionEvent::AudioEou { prob, threshold: spec.audio_eou_threshold });
                }
                Ok(Err(e)) => ctx.events.emit(SessionEvent::Warn(format!("audio EOU: {e:#}"))),
                Err(e) => warn!(target: "pulse", "audio EOU task failed: {e}"),
            },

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
                last_speech = is_speech;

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
                    deadline = Some(Instant::now() + silence);
                    let room = max_samples - speech.len();
                    speech.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    if detector {
                        push_tail(&mut tail, &chunk, tail_cap);
                    }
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
                    if detector {
                        push_tail(&mut tail, &chunk, tail_cap);
                    }
                }

                if let Some(d) = deadline {
                    let remaining_ms = d.saturating_duration_since(Instant::now()).as_millis() as u64;
                    ctx.events.emit(SessionEvent::SilenceCountdown { remaining_ms });
                }

                let due = last_eou.is_none_or(|t| t.elapsed() >= eou_every);
                if detector && talking && !tail.is_empty() && due && eou_task.is_empty() {
                    last_eou = Some(Instant::now());
                    let (eou, snapshot) = (eou.clone(), tail.clone());
                    eou_task.spawn(async move { eou.audio(&snapshot).await });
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

/// Keep the most recent `cap` samples.
fn push_tail(tail: &mut Vec<f32>, chunk: &[f32], cap: usize) {
    tail.extend_from_slice(chunk);
    if tail.len() > cap {
        tail.drain(..tail.len() - cap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Spec;
    use crate::events::Events;
    use crate::interrupt::Halt;
    use crate::stages::shared;
    use crate::traits::EnergyVad;

    type Rig = (Ctx, mpsc::Sender<Vec<f32>>, mpsc::Receiver<Vec<f32>>, PulseIo, watch::Receiver<bool>, Arc<Vad>, Eou);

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
            audio_eou: Arc::new(watch::channel(0.0).0),
        };
        let vad = Arc::new(Vad::new(Arc::new(EnergyVad::default()), &spec));
        let eou = Eou { audio: None, text: None, timeout: Duration::from_secs(1) };
        (ctx, vad_tx, seg_rx, io, timer_rx, vad, eou)
    }

    #[tokio::test]
    async fn forced_flush_does_not_trip_the_silence_gate() {
        let spec = Spec { asr_chunk_duration_ms: 100, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, timer_rx, vad, eou) = rig(spec);
        let pending = io.pending.subscribe();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, eou));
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
        let (ctx, vad_tx, mut seg_rx, io, mut timer_rx, vad, eou) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, eou));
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
        let (ctx, vad_tx, _seg_rx, io, _t, vad, eou) = rig(Spec::default());
        ctx.halt.begin_turn();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, eou));
        for _ in 0..3 {
            vad_tx.send(vec![0.3; 480]).await.unwrap();
        }
        tokio::time::timeout(Duration::from_millis(500), ctx.halt.interrupted(0)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(ctx.halt.epoch(), 1);
        ctx.halt.decommission();
        h.await.unwrap();
    }
}
