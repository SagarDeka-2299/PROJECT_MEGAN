//! # `session::supervisor` — stage supervision
//!
//! Every stage runs under a runner that restarts it if it **panics**. A slow
//! stage is never cut short: its input queue just grows. Stages drain
//! `Shared` receivers, so a restarted
//! stage picks up the same queues and upstream never notices. More than
//! `max_stage_restarts` within `stage_restart_window_ms` is fatal: the session
//! reports `SessionEvent::Fatal` and shuts down instead of crash-looping.
//!
//! A stage that *returns* (its input closed, or the kill switch) is done.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use tokio::task::JoinSet;
use tracing::warn;

use crate::events::SessionEvent;
use crate::stages::{Ctx, Heartbeat, Owned};

/// Builds a fresh instance of a stage future (called again on every restart).
pub type StageFn = Box<dyn Fn(Arc<Heartbeat>) -> BoxFuture<'static, ()> + Send + Sync>;

struct Slot {
    name: &'static str,
    hb: Arc<Heartbeat>,
}

/// Spawn every stage under supervision into `set`.
pub fn supervise(set: &mut JoinSet<()>, ctx: &Ctx, stages: Vec<(&'static str, StageFn)>) {
    let mut slots = Vec::with_capacity(stages.len());
    let mut fns = Vec::with_capacity(stages.len());
    for (name, f) in stages {
        slots.push(Slot { name, hb: Arc::default() });
        fns.push(f);
    }
    let slots = Arc::new(slots);
    for (i, f) in fns.into_iter().enumerate() {
        set.spawn(run(ctx.clone(), slots.clone(), i, f));
    }
}

async fn run(ctx: Ctx, slots: Arc<Vec<Slot>>, i: usize, stage: StageFn) {
    let slot = &slots[i];
    let window = Duration::from_millis(ctx.spec.stage_restart_window_ms);
    let mut restarts: VecDeque<Instant> = VecDeque::new();
    loop {
        slot.hb.reset();
        let mut task = Owned(tokio::spawn(stage(slot.hb.clone())));
        let result = (&mut task.0).await;

        let err = match result {
            Ok(()) => return,
            Err(_) if ctx.halt.is_killed() => return,
            Err(e) => e,
        };
        let why = if err.is_panic() { "panicked" } else { "was cancelled" };
        while restarts.front().is_some_and(|t| t.elapsed() > window) {
            restarts.pop_front();
        }
        if restarts.len() as u32 >= ctx.spec.max_stage_restarts {
            ctx.fatal(&format!("stage `{}` {why} {} times within {window:?}", slot.name, restarts.len() + 1));
            return;
        }
        restarts.push_back(Instant::now());
        warn!(target: "nexus_session", stage = slot.name, "♻️ stage {why} — restarting");
        ctx.events.emit(SessionEvent::StageRestarted { stage: slot.name.into() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Spec;
    use crate::events::Events;
    use crate::interrupt::Halt;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn ctx(spec: Spec) -> (Ctx, crate::events::SessionEventRx) {
        let (ev, rx) = Events::channel(256);
        (Ctx::new(Arc::new(spec), Arc::new(Halt::new()), ev), rx)
    }

    #[tokio::test]
    async fn panicking_stage_is_restarted_then_fatal_past_budget() {
        let (ctx, mut rx) = ctx(Spec { max_stage_restarts: 2, ..Spec::default() });
        let runs = Arc::new(AtomicU32::new(0));
        let r = runs.clone();
        let stage: StageFn = Box::new(move |_| {
            let r = r.clone();
            Box::pin(async move {
                r.fetch_add(1, Ordering::SeqCst);
                panic!("boom");
            })
        });
        let mut set = JoinSet::new();
        supervise(&mut set, &ctx, vec![("boomer", stage)]);
        tokio::time::timeout(Duration::from_secs(2), ctx.halt.killed()).await.expect("never went fatal");
        assert_eq!(runs.load(Ordering::SeqCst), 3, "initial run + 2 restarts");
        let mut restarted = 0;
        let mut fatal = false;
        while let Ok(e) = rx.try_recv() {
            match e {
                SessionEvent::StageRestarted { .. } => restarted += 1,
                SessionEvent::Fatal(_) => fatal = true,
                _ => {}
            }
        }
        assert_eq!((restarted, fatal), (2, true));
    }
}
