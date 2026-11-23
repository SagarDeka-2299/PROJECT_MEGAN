//! # `stages` — the cascade, one loop per stage
//!
//! Mirrors the reference Python assistant: every stage is a long-lived loop
//! connected to its neighbours by bounded queues; the LLM and TTS work of one
//! reply runs as a **per-turn task** that a barge-in cancels outright.
//!
//! ```text
//!  mic PCM ─► frame ─► pulse ─► scribe ─► [query slot] ─► oracle ─► turn(LLM) ─► chorus ─► echo ─► speaker PCM
//!             (chunk)  (VAD,    (ASR + turn judge:        (settle,   sentences   (TTS,     (pacing,
//!                      pause,    timeout OR complete       commit)   ─ text ─►   phrase    heard-ledger)
//!                      timeout)  → wake oracle;                       queue      cache)
//!                        │       incomplete → filler ────────────────────►┘
//!                        └─► Halt::barge_in (epoch++: turn aborted, text + playback queues cleared)
//! ```
//!
//! Stages share a [`Ctx`] (spec, halt, events, error budget) and report
//! liveness through a [`Heartbeat`] that the session watchdog inspects.

pub mod chorus;
pub mod echo;
pub mod frame;
pub mod ledger;
pub mod oracle;
pub mod pulse;
pub mod scribe;

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::config::Spec;
use crate::events::{Events, SessionEvent};
use crate::interrupt::Halt;

/// A receiver shared across restarts of the stage that drains it: a restarted
/// stage re-locks the same queue, so upstream senders never see it closed.
pub type Shared<T> = Arc<Mutex<T>>;

pub fn shared<T>(v: T) -> Shared<T> {
    Arc::new(Mutex::new(v))
}

/// State every stage needs.
#[derive(Clone)]
pub struct Ctx {
    pub spec: Arc<Spec>,
    pub halt: Arc<Halt>,
    pub events: Events,
    /// The recent past of the mic and the camera, for prompts that name it.
    pub media: Arc<crate::media::Media>,
    failures: Arc<AtomicU32>,
}

impl Ctx {
    pub fn new(spec: Arc<Spec>, halt: Arc<Halt>, events: Events) -> Self {
        let media = Arc::new(crate::media::Media::new(spec.input_sample_rate_hz));
        Self { spec, halt, events, media, failures: Arc::new(AtomicU32::new(0)) }
    }

    /// A turn succeeded — reset the consecutive-failure budget.
    pub fn turn_ok(&self) {
        self.failures.store(0, Ordering::Relaxed);
    }

    /// A turn failed after every retry and fallback. Surfaces the error and,
    /// past `max_consecutive_failures`, gives up on the session.
    pub fn turn_failed(&self, what: &str) {
        self.events.emit(SessionEvent::Error(what.to_string()));
        let n = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= self.spec.max_consecutive_failures {
            self.fatal(&format!("{n} consecutive failed turns (last: {what})"));
        }
    }

    /// Give up: tell the consumer and shut the session down.
    pub fn fatal(&self, why: &str) {
        tracing::error!(target: "nexus_session", "💀 fatal: {why}");
        self.events.emit(SessionEvent::Fatal(why.to_string()));
        self.halt.decommission();
    }
}

/// A part of VESPER that broke: said aloud ([`Trouble::phrase`], voiced at
/// session start so it plays even when the TTS is the broken part) and logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// STT.
    Hearing,
    /// LLM.
    Brain,
    /// TTS.
    VocalCord,
}

impl Trouble {
    pub const ALL: [Trouble; 3] = [Trouble::Hearing, Trouble::Brain, Trouble::VocalCord];

    pub fn phrase(self) -> &'static str {
        match self {
            Trouble::Hearing => "There is something wrong with my hearing.",
            Trouble::Brain => "There is something wrong with my brain.",
            Trouble::VocalCord => "There is something wrong with my vocal cord.",
        }
    }
}

/// Liveness beacon: a stage marks itself busy while it processes one item.
#[derive(Debug)]
pub struct Heartbeat {
    origin: Instant,
    /// ms since `origin` when the current item started; 0 = idle.
    busy_since: AtomicU64,
}

impl Default for Heartbeat {
    fn default() -> Self {
        Self { origin: Instant::now(), busy_since: AtomicU64::new(0) }
    }
}

impl Heartbeat {
    /// Mark busy until the returned guard drops.
    pub fn busy(&self) -> Busy<'_> {
        let now = self.origin.elapsed().as_millis() as u64;
        self.busy_since.store(now.max(1), Ordering::Relaxed);
        Busy(self)
    }

    pub fn reset(&self) {
        self.busy_since.store(0, Ordering::Relaxed);
    }
}

pub struct Busy<'a>(&'a Heartbeat);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.reset();
    }
}

/// A spawned task that is aborted when its owner drops it, so no work can
/// outlive the stage (or turn) that started it.
pub struct Owned<T>(pub JoinHandle<T>);

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
