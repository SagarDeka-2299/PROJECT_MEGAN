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
//!
//! **Hold and resume.** Sent audio is kept until it has certainly been heard.
//! When playback is *held* (a sound over the agent, see `Halt::hold`) nothing
//! more is sent and the consumer drops what it buffered. If the sound turns
//! out to have no words, playback **resumes from the sample that was audible
//! at the cut** — resending audio that was already synthesised (never asking
//! the TTS again), with a short fade-in — rewound by `resume_rewind_ms`
//! (never back into an earlier turn) so the listener catches the thread
//! again — and everything after is rescheduled, in the ledgers too.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::{info, warn};

use crate::audio::{f32_to_i16_bytes, rms};
use crate::control::PipeRx;
use crate::events::{Phase, SessionEvent};
use crate::stages::chorus::Segment;
use crate::stages::ledger::Ledger;
use crate::stages::{Ctx, Shared};

/// How long sent audio is kept after it should have finished playing (plus
/// the resume rewind: a resume may replay that much).
const RETAIN: Duration = Duration::from_millis(500);
/// Fade-in on the first resent audio after a resume (no click at the seam).
const FADE_MS: f64 = 10.0;
/// Sending a chunk this much later than planned eats into the consumer's buffer: logged.
const LATE: Duration = Duration::from_millis(60);

pub struct EchoIo {
    pub seg_rx: Shared<PipeRx<Segment>>,
    pub output_tx: mpsc::Sender<Vec<u8>>,
}

/// A scheduled segment whose audio may still be (or become) audible.
struct Flight {
    pcm: Vec<f32>,
    ledger: Arc<Ledger>,
    /// The control run it belongs to (a restart drops it).
    run: u64,
    /// When sample 0 is (estimated to be) audible.
    start: Instant,
    /// Next sample to send.
    next: usize,
    /// Fade in the next chunk (the first one resent after a resume).
    fade: bool,
}

impl Flight {
    fn end(&self, rate: f64) -> Instant {
        self.start + Duration::from_secs_f64(self.pcm.len() as f64 / rate)
    }
}

enum Step {
    Killed,
    Closed,
    Interrupted,
    Held,
    Segment(u64, Segment),
    Sent,
}

struct Pacing {
    rate: f64,
    chunk: usize,
    lead: Duration,
    latency: Duration,
    rewind: Duration,
}

pub async fn echo_loop(ctx: Ctx, io: EchoIo) {
    let spec = ctx.spec.clone();
    let mut seg_rx = io.seg_rx.lock().await;
    let pace = Pacing {
        rate: spec.output_sample_rate_hz as f64,
        chunk: spec.output_chunk_samples(),
        lead: Duration::from_millis(spec.output_lead_ms as u64),
        latency: Duration::from_millis(spec.output_latency_ms as u64),
        rewind: Duration::from_millis(spec.resume_rewind_ms),
    };
    let mut audible_until = Instant::now();
    let mut epoch_seen = ctx.halt.epoch();
    let mut total: u64 = 0;
    let mut flights: VecDeque<Flight> = VecDeque::new();

    info!(target: "echo", "🔊 Echo online");
    loop {
        // Forget audio that has certainly been heard.
        let now = Instant::now();
        while flights.front().is_some_and(|f| f.next >= f.pcm.len() && f.end(pace.rate) + RETAIN + pace.rewind < now) {
            flights.pop_front();
        }

        let step = if let Some(f) = flights.iter_mut().find(|f| f.next < f.pcm.len()) {
            send(&ctx, &io.output_tx, f, &pace, &mut total).await
        } else {
            tokio::select! {
                biased;
                _ = ctx.halt.killed() => Step::Killed,
                _ = ctx.halt.interrupted(epoch_seen) => Step::Interrupted,
                _ = ctx.halt.held() => Step::Held,
                s = seg_rx.recv() => s.map_or(Step::Closed, |s| Step::Segment(s.run, s.into_inner())),
            }
        };

        match step {
            Step::Killed | Step::Closed => break,
            Step::Sent => {}
            Step::Interrupted => {
                // Restart: nothing scheduled plays any more; the pipe drops the
                // rest of the old run by itself.
                epoch_seen = ctx.halt.epoch();
                audible_until = Instant::now();
                flights.clear();
            }
            Step::Held => {
                let Some(cut) = ctx.halt.held_at() else { continue }; // already decided
                info!(target: "echo", "⏸ playback held");
                tokio::select! {
                    biased;
                    _ = ctx.halt.killed() => break,
                    _ = ctx.halt.unheld() => {}
                }
                if ctx.halt.epoch() != epoch_seen {
                    continue; // confirmed: the interrupt is handled next round
                }
                resume(&ctx, cut, &mut flights, &mut audible_until, &pace);
            }
            Step::Segment(run, seg) => {
                if ctx.halt.is_turn_active() && !ctx.halt.is_held() {
                    ctx.halt.audible();
                    ctx.events.phase(Phase::Speaking);
                }
                let start = audible_until.max(Instant::now() + pace.latency);
                let dur = Duration::from_secs_f64(seg.pcm.len() as f64 / pace.rate);
                audible_until = start + dur;
                if seg.cont {
                    if !seg.text.is_empty() {
                        seg.ledger.append_text(&seg.text); // a live reply: the sentences sent since
                    }
                    seg.ledger.extended(start, dur, seg.words);
                } else {
                    seg.ledger.scheduled(&seg.text, start, dur, seg.words);
                }
                flights.push_back(Flight { pcm: seg.pcm, ledger: seg.ledger, run, start, next: 0, fade: false });
            }
        }
    }
    info!(target: "echo", "🔇 Echo stopped");
}

/// Send `f`'s remaining audio, paced, until it is all out or something
/// happens (a hold, a barge-in, shutdown).
async fn send(ctx: &Ctx, out: &mpsc::Sender<Vec<u8>>, f: &mut Flight, pace: &Pacing, total: &mut u64) -> Step {
    while f.next < f.pcm.len() {
        let end = (f.next + pace.chunk).min(f.pcm.len());
        let due = f.start + Duration::from_secs_f64(f.next as f64 / pace.rate);
        let mut piece = f.pcm[f.next..end].to_vec();
        if std::mem::take(&mut f.fade) {
            let n = ((pace.rate * FADE_MS / 1000.0) as usize).min(piece.len()).max(1);
            piece.iter_mut().take(n).enumerate().for_each(|(i, s)| *s *= i as f32 / n as f32);
        }
        let (bytes, level) = (f32_to_i16_bytes(&piece), rms(&piece));
        let n = bytes.len();
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => return Step::Killed,
            _ = ctx.halt.interrupted(f.run) => return Step::Interrupted,
            _ = ctx.halt.held() => return Step::Held,
            r = async {
                let at = due.checked_sub(pace.lead + pace.latency).unwrap_or(due);
                tokio::time::sleep_until(at).await;
                let woke = Instant::now();
                let r = out.send(bytes).await;
                let (late, blocked) = (woke.saturating_duration_since(at), woke.elapsed());
                if late + blocked > LATE {
                    warn!(target: "echo", late_ms = late.as_millis() as u64, send_ms = blocked.as_millis() as u64, "output behind schedule");
                }
                r
            } => if r.is_err() { return Step::Closed },
        }
        f.next = end;
        *total += n as u64;
        ctx.events.emit(SessionEvent::PlaybackQueued { bytes: n, total_so_far: *total, level });
    }
    Step::Sent
}

/// The held sound had no words: go on from the sample that was audible
/// `rewind` before `cut` (not before the reply playing at the cut began). The
/// consumer dropped what it buffered, so resend from there; what comes after
/// plays later by the pause plus the rewind.
fn resume(ctx: &Ctx, cut: Instant, flights: &mut VecDeque<Flight>, audible_until: &mut Instant, pace: &Pacing) {
    let resume_at = Instant::now() + pace.latency;
    let from = rewind_to(flights, cut, pace);
    let shift = resume_at.saturating_duration_since(from);
    let mut ledgers: Vec<Arc<Ledger>> = Vec::new();
    let mut first = true;
    for f in flights.iter_mut().filter(|f| f.end(pace.rate) > from) {
        let audible = (from.saturating_duration_since(f.start).as_secs_f64() * pace.rate) as usize;
        f.next = f.next.min(audible);
        f.start += shift;
        f.fade = std::mem::take(&mut first);
        if !ledgers.iter().any(|l| Arc::ptr_eq(l, &f.ledger)) {
            ledgers.push(f.ledger.clone());
        }
    }
    if *audible_until > from {
        *audible_until += shift;
    }
    for l in ledgers {
        l.resumed(cut, from, shift);
    }
    info!(target: "echo", pause_ms = resume_at.saturating_duration_since(cut).as_millis() as u64, rewind_ms = (cut - from).as_millis() as u64, "▶️ not speech — resuming before where it stopped");
    ctx.events.emit(SessionEvent::PlaybackResumed);
    if ctx.halt.is_turn_active() && !first {
        ctx.events.phase(Phase::Speaking);
    }
}

/// Where a resume replays from: `rewind` before `cut`, moved back to the
/// start of the word playing there (TTS word timings) so no word is cut in
/// half; not before the start of the reply that was playing at the cut (or
/// played last before it).
fn rewind_to(flights: &VecDeque<Flight>, cut: Instant, pace: &Pacing) -> Instant {
    let from = cut.checked_sub(pace.rewind).unwrap_or(cut);
    let Some(current) = flights.iter().rev().find(|f| f.start < cut) else { return cut };
    let reply_start = flights.iter().filter(|f| Arc::ptr_eq(&f.ledger, &current.ledger)).map(|f| f.start).min().unwrap_or(cut);
    let from = from.max(reply_start);
    let on_word = flights.iter().find(|f| f.start <= from && from < f.end(pace.rate)).and_then(|f| f.ledger.word_start(from)).unwrap_or(from);
    on_word.max(reply_start).min(cut)
}
