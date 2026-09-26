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

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub struct Halt {
    kill: CancellationToken,
    epoch: watch::Sender<u64>,
    assistant_active: AtomicBool,
}

impl Halt {
    pub fn new() -> Self {
        Self {
            kill: CancellationToken::new(),
            epoch: watch::Sender::new(0),
            assistant_active: AtomicBool::new(false),
        }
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

    /// Current barge-in epoch. Stamp new turns / segments with it.
    pub fn epoch(&self) -> u64 {
        *self.epoch.borrow()
    }

    /// Mark an assistant turn as active (called when the gate fires).
    pub fn begin_turn(&self) {
        self.assistant_active.store(true, Ordering::SeqCst);
    }

    /// Mark the active turn as finished (its audio has played out).
    pub fn end_turn(&self) {
        self.assistant_active.store(false, Ordering::SeqCst);
    }

    pub fn is_turn_active(&self) -> bool {
        self.assistant_active.load(Ordering::SeqCst)
    }

    /// User speech detected. If an assistant turn is active, cancel it by
    /// bumping the epoch. Returns `true` only for the call that fired.
    pub fn barge_in(&self) -> bool {
        if self.assistant_active.swap(false, Ordering::SeqCst) {
            self.epoch.send_modify(|e| *e += 1);
            tracing::debug!(target: "halt", epoch = self.epoch(), "⚡ BARGE-IN");
            true
        } else {
            false
        }
    }

    /// Resolves once the epoch differs from `since` (i.e. a barge-in happened
    /// after the caller stamped `since`). Resolves immediately if it already has.
    pub async fn interrupted(&self, since: u64) {
        let mut rx = self.epoch.subscribe();
        let _ = rx.wait_for(|e| *e != since).await;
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
}
