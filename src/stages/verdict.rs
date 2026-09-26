//! # Stage 5 — `verdict` — end-of-turn AND gate
//!
//! **VERDICT — Voice End-of-turn Resolution & Dialogue-Initiation Controller.**
//! The `&` node of the architecture: the brain may only start when every
//! speech segment has been transcribed (`pending == 0`) **and** either
//!
//! - **slow path** — the silence timer expired, or
//! - **fast path** — the turn judge ruled the query complete while the user is
//!   quiet (a fresh ruling, made after the previous fire).
//!
//! A fire consumes the timer and the ruling, so each user turn fires once.

use std::sync::Arc;

use tokio::sync::{watch, Notify};
use tracing::info;

use crate::events::{GatePath, SessionEvent};
use crate::stages::scribe::Judged;
use crate::stages::Ctx;

pub struct VerdictIo {
    pub pending: watch::Receiver<usize>,
    pub timer: watch::Receiver<bool>,
    /// `true` while the VAD hears the user.
    pub speaking: watch::Receiver<bool>,
    pub verdict: watch::Receiver<Option<Judged>>,
    pub brain: Arc<Notify>,
    /// Consumes the timer after a fire.
    pub timer_tx: Arc<watch::Sender<bool>>,
}

pub async fn verdict_loop(ctx: Ctx, mut io: VerdictIo) {
    info!(target: "verdict", "🔒 Verdict armed");
    // A ruling only counts if it arrived after the previous fire.
    let mut fresh = false;
    loop {
        let asr_done = *io.pending.borrow() == 0;
        let slow = asr_done && *io.timer.borrow();
        let complete = io.verdict.borrow().as_ref().is_some_and(|j| j.verdict.complete);
        let fast = asr_done && fresh && complete && !*io.speaking.borrow();

        if slow || fast {
            let path = match (slow, fast) {
                (true, true) => GatePath::Both,
                (true, false) => GatePath::Slow,
                _ => GatePath::Fast,
            };
            info!(target: "verdict", path = path.label(), "🟢 gate fired");
            ctx.events.emit(SessionEvent::GateFired { path });
            io.timer_tx.send_replace(false);
            fresh = false;
            io.brain.notify_one();
        }

        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            r = io.pending.changed() => if r.is_err() { break },
            r = io.timer.changed() => if r.is_err() { break },
            r = io.speaking.changed() => if r.is_err() { break },
            r = io.verdict.changed() => if r.is_err() { break } else { fresh = true },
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
    use crate::traits::TurnVerdict;
    use std::time::Duration;

    struct Rig {
        ctx: Ctx,
        pending: watch::Sender<usize>,
        timer: Arc<watch::Sender<bool>>,
        speaking: watch::Sender<bool>,
        verdict: watch::Sender<Option<Judged>>,
        brain: Arc<Notify>,
        task: tokio::task::JoinHandle<()>,
    }

    fn rig(pending: usize) -> Rig {
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(Arc::new(Spec::default()), Arc::new(Halt::new()), events);
        let (pending_tx, pending) = watch::channel(pending);
        let timer = Arc::new(watch::channel(false).0);
        let (speaking_tx, speaking) = watch::channel(false);
        let (verdict_tx, verdict) = watch::channel(None);
        let brain = Arc::new(Notify::new());
        let io = VerdictIo { pending, timer: timer.subscribe(), speaking, verdict, brain: brain.clone(), timer_tx: timer.clone() };
        let task = tokio::spawn(verdict_loop(ctx.clone(), io));
        Rig { ctx, pending: pending_tx, timer, speaking: speaking_tx, verdict: verdict_tx, brain, task }
    }

    fn ruling(complete: bool) -> Option<Judged> {
        Some(Judged { query: "q".into(), verdict: TurnVerdict { complete, filler: None } })
    }

    async fn fires(brain: &Notify) -> bool {
        tokio::time::timeout(Duration::from_millis(80), brain.notified()).await.is_ok()
    }

    #[tokio::test]
    async fn a_complete_ruling_fires_the_fast_path_once_and_only_while_quiet() {
        let r = rig(0);
        r.speaking.send_replace(true);
        r.verdict.send_replace(ruling(true));
        assert!(!fires(&r.brain).await, "fired while the user was speaking");
        r.speaking.send_replace(false);
        assert!(fires(&r.brain).await, "fast path did not fire");
        assert!(!fires(&r.brain).await, "re-fired on a stale ruling");
        r.verdict.send_replace(ruling(false));
        assert!(!fires(&r.brain).await, "fired on an incomplete ruling");
        r.ctx.halt.decommission();
        r.task.await.unwrap();
    }

    #[tokio::test]
    async fn slow_path_fires_once_per_timer_edge_and_waits_for_pending_asr() {
        let r = rig(1);
        r.timer.send_replace(true);
        assert!(!fires(&r.brain).await, "fired while ASR pending");
        r.pending.send_replace(0);
        assert!(fires(&r.brain).await, "did not fire");
        assert!(!fires(&r.brain).await, "double fire");
        assert!(!*r.timer.borrow(), "timer not consumed");
        r.ctx.halt.decommission();
        r.task.await.unwrap();
    }
}
