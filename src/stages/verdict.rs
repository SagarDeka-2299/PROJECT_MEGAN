//! # Stage 5 — `verdict` — end-of-turn AND gate
//!
//! **VERDICT — Voice End-of-turn Resolution & Dialogue-Initiation Controller.**
//! The `&` node of the architecture: the brain may only start when every
//! speech segment has been transcribed (`pending == 0`) **and** either
//!
//! - **slow path** — the silence timer expired, or
//! - **fast path** — the audio *and* text end-of-turn detectors both agree.
//!
//! A fire consumes the timer/probabilities, so each user turn fires once.

use std::sync::Arc;

use tokio::sync::{watch, Notify};
use tracing::info;

use crate::events::{GatePath, SessionEvent};
use crate::stages::Ctx;

pub struct VerdictIo {
    pub pending: watch::Receiver<usize>,
    pub timer: watch::Receiver<bool>,
    pub audio_eou: watch::Receiver<f32>,
    pub text_eou: watch::Receiver<f32>,
    /// `INFINITY` disables the fast path (a detector is not configured).
    pub audio_threshold: f32,
    pub text_threshold: f32,
    pub brain: Arc<Notify>,
    /// Consumes the timer after a fire.
    pub timer_tx: Arc<watch::Sender<bool>>,
}

pub async fn verdict_loop(ctx: Ctx, mut io: VerdictIo) {
    info!(target: "verdict", audio = io.audio_threshold, text = io.text_threshold, "🔒 Verdict armed");
    // A detector vote only counts if it arrived after the previous fire.
    let (mut audio_fresh, mut text_fresh) = (false, false);
    loop {
        let asr_done = *io.pending.borrow() == 0;
        let timer = *io.timer.borrow();
        let audio = *io.audio_eou.borrow();
        let text = *io.text_eou.borrow();
        let slow = asr_done && timer;
        let fast = asr_done
            && audio_fresh
            && text_fresh
            && audio >= io.audio_threshold
            && text >= io.text_threshold;

        if slow || fast {
            let path = match (slow, fast) {
                (true, true) => GatePath::Both,
                (true, false) => GatePath::Slow,
                _ => GatePath::Fast,
            };
            info!(target: "verdict", path = path.label(), audio, text, "🟢 gate fired");
            ctx.events.emit(SessionEvent::GateFired { path });
            io.timer_tx.send_replace(false);
            (audio_fresh, text_fresh) = (false, false);
            io.brain.notify_one();
        }

        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            r = io.pending.changed() => if r.is_err() { break },
            r = io.timer.changed() => if r.is_err() { break },
            r = io.audio_eou.changed() => if r.is_err() { break } else { audio_fresh = true },
            r = io.text_eou.changed() => if r.is_err() { break } else { text_fresh = true },
        }
    }
    info!(target: "verdict", "🔇 Verdict stopped");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Spec;
    use crate::events::Events;
    use crate::interrupt::Halt;
    use std::time::Duration;

    #[tokio::test]
    async fn fast_path_needs_fresh_votes_from_both_detectors() {
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(Arc::new(Spec::default()), Arc::new(Halt::new()), events);
        let (audio_tx, audio_eou) = watch::channel(0.0f32);
        let (text_tx, text_eou) = watch::channel(0.0f32);
        let timer_tx = Arc::new(watch::channel(false).0);
        let brain = Arc::new(Notify::new());
        let (_pending_tx, pending) = watch::channel(0usize);
        let io = VerdictIo {
            pending,
            timer: timer_tx.subscribe(),
            audio_eou,
            text_eou,
            audio_threshold: 0.7,
            text_threshold: 0.5,
            brain: brain.clone(),
            timer_tx,
        };
        let h = tokio::spawn(verdict_loop(ctx.clone(), io));
        let quick = Duration::from_millis(80);
        audio_tx.send_replace(0.9);
        assert!(tokio::time::timeout(quick, brain.notified()).await.is_err(), "fired on one vote");
        text_tx.send_replace(0.8);
        assert!(tokio::time::timeout(quick, brain.notified()).await.is_ok(), "fast path did not fire");
        // Same high values, no new votes → no re-fire.
        assert!(tokio::time::timeout(quick, brain.notified()).await.is_err(), "re-fired on stale votes");
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn fires_once_per_timer_edge_and_waits_for_pending_asr() {
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(Arc::new(Spec::default()), Arc::new(Halt::new()), events);
        let (pending_tx, pending) = watch::channel(1usize);
        let timer_tx = Arc::new(watch::channel(false).0);
        let brain = Arc::new(Notify::new());
        let (_audio_tx, audio_eou) = watch::channel(0.0);
        let (_text_tx, text_eou) = watch::channel(0.0);
        let io = VerdictIo {
            pending,
            timer: timer_tx.subscribe(),
            audio_eou,
            text_eou,
            audio_threshold: f32::INFINITY,
            text_threshold: f32::INFINITY,
            brain: brain.clone(),
            timer_tx: timer_tx.clone(),
        };
        let h = tokio::spawn(verdict_loop(ctx.clone(), io));
        let quick = Duration::from_millis(80);

        timer_tx.send_replace(true);
        assert!(tokio::time::timeout(quick, brain.notified()).await.is_err(), "fired while ASR pending");
        pending_tx.send_replace(0);
        assert!(tokio::time::timeout(quick, brain.notified()).await.is_ok(), "did not fire");
        assert!(tokio::time::timeout(quick, brain.notified()).await.is_err(), "double fire");
        assert!(!*timer_tx.borrow(), "timer not consumed");

        ctx.halt.decommission();
        h.await.unwrap();
    }
}
