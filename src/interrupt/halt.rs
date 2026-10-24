//! # `interrupt::halt` — Barge-In + KillSwitch control plane
//!
//! ## HALT — Handler for Asynchronous Lifecycle & Termination
//!
//! Two signals every stage can observe:
//!
//! | Signal       | Primitive                  | Meaning                                    |
//! |--------------|----------------------------|--------------------------------------------|
//! | barge-in     | `watch<u64>` epoch counter | the user spoke over the agent — drop the turn |
//! | kill switch  | `CancellationToken`        | the session is shutting down                  |
//!
//! Barge-in is **level-triggered**: it bumps an epoch instead of pulsing a
//! `Notify`, so a task that is busy (awaiting the LLM, a send, a TTS call) when
//! it fires still sees it the moment it looks. Every turn and every queued
//! audio segment is tagged with the epoch it was created in; anything tagged
//! with an older epoch is stale and gets dropped. Nothing can be missed.
//!
//! A barge-in only fires while an assistant turn is *active* (from gate fire
//! until its audio has finished playing), and at most once per turn.
//!
//! **Tentative barge-in** ([`Halt::hold`]): sound over the agent first only
//! *holds* playback at the instant it was detected (the cut). The epoch is
//! untouched, so the turn — its LLM stream, synthesised audio, ledger — lives
//! on until the sound is transcribed: [`Halt::confirm`] (words: a real
//! barge-in, split at the cut) or [`Halt::release`] (no words: resume).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::control::Control;

#[derive(Debug)]
pub struct Halt {
    kill: CancellationToken,
    assistant_active: AtomicBool,
    /// The active turn's audio has started playing.
    audible: AtomicBool,
    /// The reply path's stop / resume / restart (the epoch is its run).
    control: Control,
    /// When the last barge-in (or hold) cut playback: what was heard ends here.
    cut: Mutex<Option<Instant>>,
    /// The active turn cannot be cut or held (a filler: short, said at once).
    sealed: AtomicBool,
}

impl Halt {
    pub fn new() -> Self {
        Self { kill: CancellationToken::new(), assistant_active: AtomicBool::new(false), audible: AtomicBool::new(false), control: Control::new(), cut: Mutex::new(None), sealed: AtomicBool::new(false) }
    }

    /// The reply path's control plane (pipes are made from it).
    pub fn control(&self) -> &Control {
        &self.control
    }

    // ── Kill switch ───────────────────────────────────────────────────────

    /// Begin full session shutdown.
    pub fn decommission(&self) {
        tracing::info!(target: "halt", "🔴 KillSwitch activated — session decommissioning");
        self.kill.cancel();
    }

    pub fn is_killed(&self) -> bool {
        self.kill.is_cancelled()
    }

    /// Resolves once the session is shutting down.
    pub async fn killed(&self) {
        self.kill.cancelled().await
    }

    // ── Barge-in ──────────────────────────────────────────────────────────

    /// Current barge-in epoch (the control's run).
    pub fn epoch(&self) -> u64 {
        self.control.run()
    }

    /// Mark an assistant turn as active (called when the gate fires).
    pub fn begin_turn(&self) {
        self.audible.store(false, Ordering::SeqCst); // silent until its audio plays
        self.sealed.store(false, Ordering::SeqCst);
        self.assistant_active.store(true, Ordering::SeqCst);
    }

    /// The active turn plays to its end: user speech neither cuts nor holds it.
    pub fn seal(&self) {
        self.sealed.store(true, Ordering::SeqCst);
    }

    /// The active turn's audio started playing (Echo).
    pub fn audible(&self) {
        self.audible.store(true, Ordering::SeqCst);
    }

    /// The assistant is speaking: an active turn whose audio has started
    /// (not while it is still thinking, nor after it played out).
    pub fn is_audible(&self) -> bool {
        self.is_turn_active() && self.audible.load(Ordering::SeqCst)
    }

    /// Mark the active turn as finished (its audio has played out). A hold
    /// never outlives its turn: one still standing is released.
    pub fn end_turn(&self) {
        self.assistant_active.store(false, Ordering::SeqCst);
        self.control.resume();
    }

    pub fn is_turn_active(&self) -> bool {
        self.assistant_active.load(Ordering::SeqCst)
    }

    /// User speech over an active turn: **restart** the reply path (drop the
    /// turn). Returns `true` only for the call that fired.
    pub fn barge_in(&self) -> bool {
        if self.sealed.load(Ordering::SeqCst) {
            return false; // a filler plays out
        }
        if self.assistant_active.swap(false, Ordering::SeqCst) {
            let cut = self.control.stopped_at().unwrap_or_else(Instant::now);
            *self.cut.lock().unwrap_or_else(|p| p.into_inner()) = Some(cut);
            self.control.restart();
            tracing::debug!(target: "halt", epoch = self.epoch(), "⚡ BARGE-IN");
            true
        } else {
            false
        }
    }

    /// Sound over an active turn: **stop** the reply path here, keep the turn.
    /// `true` only for the call that stopped it.
    pub fn hold(&self) -> bool {
        !self.sealed.load(Ordering::SeqCst) && self.is_turn_active() && self.control.stop()
    }

    /// The held sound needs a new answer: a barge-in after all (cut where held).
    /// With no turn left to cut, the hold is simply released (never left standing).
    pub fn confirm(&self) -> bool {
        if !self.is_held() {
            return false;
        }
        let fired = self.barge_in();
        if !fired {
            self.release();
        }
        fired
    }

    /// The held sound needs no new answer: **resume**. `true` if it was held.
    pub fn release(&self) -> bool {
        self.control.resume()
    }

    pub fn is_held(&self) -> bool {
        self.control.is_stopped()
    }

    /// When playback was held, while it is.
    pub fn held_at(&self) -> Option<Instant> {
        self.control.stopped_at()
    }

    /// Resolves once playback is held.
    pub async fn held(&self) {
        self.control.stopped().await
    }

    /// Resolves once playback is no longer held (resumed or restarted).
    pub async fn unheld(&self) {
        self.control.running().await
    }

    /// Where the last barge-in cut the reply off: the heard prefix ends here.
    pub fn cut(&self) -> Option<Instant> {
        *self.cut.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Resolves once the epoch differs from `since` (a restart happened).
    /// Resolves immediately if it already has.
    pub async fn interrupted(&self, since: u64) {
        self.control.restarted(since).await
    }
}

impl Default for Halt {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn barge_in_only_fires_during_an_active_turn_and_once() {
        let h = Halt::new();
        assert!(!h.barge_in(), "no turn active");
        h.begin_turn();
        assert!(h.barge_in());
        assert!(!h.barge_in(), "second speech frame must not re-fire");
        assert_eq!(h.epoch(), 1);
    }

    #[test]
    fn a_hold_is_confirmed_as_a_barge_in_or_released() {
        let h = Halt::new();
        assert!(!h.hold(), "no turn active");
        h.begin_turn();
        assert!(h.hold());
        assert!(!h.hold(), "one hold at a time");
        assert!(h.release(), "no words: resume");
        assert!(!h.is_held() && h.is_turn_active() && h.epoch() == 0, "the turn lives on");
        assert!(h.hold());
        let cut = h.held_at().unwrap();
        assert!(h.confirm(), "words: a barge-in");
        assert_eq!((h.epoch(), h.cut()), (1, Some(cut)), "cut where it was held");
        assert!(!h.confirm() && !h.release(), "nothing held any more");
    }

    #[tokio::test]
    async fn interruption_is_level_triggered() {
        // The waiter subscribes AFTER the barge-in fired — it must still see it.
        let h = Arc::new(Halt::new());
        let stamp = h.epoch();
        h.begin_turn();
        h.barge_in();
        tokio::time::timeout(Duration::from_millis(100), h.interrupted(stamp))
            .await
            .expect("late observer missed the barge-in");
    }

    #[tokio::test]
    async fn kill_switch_propagates() {
        let h = Halt::new();
        h.decommission();
        assert!(h.is_killed());
        tokio::time::timeout(Duration::from_millis(100), h.killed()).await.unwrap();
    }

    #[test]
    fn a_hold_never_outlives_its_turn() {
        let h = Halt::new();
        h.begin_turn();
        assert!(h.hold() && h.is_held());
        h.end_turn();
        assert!(!h.is_held(), "the turn ended: its hold is released");

        h.begin_turn();
        assert!(h.hold());
        h.assistant_active.store(false, Ordering::SeqCst); // the turn went away under the hold
        assert!(!h.confirm(), "no turn to cut");
        assert!(!h.is_held(), "…so the hold is released, not left standing");
    }
}
