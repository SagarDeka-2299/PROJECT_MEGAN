//! # `interrupt::halt` — Barge-In Interrupt Bus
//!
//! ## HALT — Handler for Asynchronous Lifecycle & Termination
//!
//! **Halt** is the pipeline's shared control-plane bus. Any stage can trigger it
//! to immediately cancel the active thinking and speech-generation tasks (the
//! barge-in path), and the orchestrator uses it to tear the whole session down
//! (the kill-switch path). It is the one place all stages watch for "stop now"
//! signals, broadcast rather than point-to-point so a single fire reaches every
//! consumer.
//!
//! ## Signals
//!
//! | Signal          | Type                  | Meaning                                          |
//! |-----------------|-----------------------|--------------------------------------------------|
//! | `barge_in`      | `tokio::sync::Notify` | User started speaking; cancel Brain + TTS now    |
//! | `kill_switch`   | `CancellationToken`   | Entire session is shutting down (decommission)   |
//!
//! ## Usage Pattern
//!
//! ```rust,ignore
//! // In pulse (VAD loop), when speech is detected while TTS is active:
//! halt.trigger_barge_in();
//!
//! // In oracle loop, racing LLM stream against barge-in:
//! tokio::select! {
//!     _ = brain_task => { /* generation complete */ }
//!     _ = halt.barge_in.notified() => {
//!         brain_task.abort();
//!         halt.reset_barge_in();
//!     }
//! }
//! ```

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// The barge-in interrupt bus for a single [`NexusSession`].
///
/// Shared (via `Arc`) across all pipeline stage tasks.  All signals are
/// non-blocking to fire, safe to call from any async context.
///
/// [`NexusSession`]: crate::session::NexusSession
#[derive(Debug)]
pub struct Halt {
    /// **KillSwitch** — signals full session termination.
    ///
    /// When cancelled, every stage loop should detect it via
    /// `kill_switch.is_cancelled()` or `kill_switch.cancelled().await`
    /// and exit cleanly.
    pub kill_switch: CancellationToken,

    /// **Barge-In Notify** — fires when the user speaks while the AI is talking.
    ///
    /// Stages that must abort on barge-in `select!` on this notifier.
    /// After handling, call [`reset_barge_in`] to arm it again.
    ///
    /// [`reset_barge_in`]: Halt::reset_barge_in
    pub barge_in: Arc<Notify>,

    /// Atomic flag set `true` while a barge-in is actively being processed.
    /// Prevents double-triggers before the pipeline has reset.
    barge_in_active: Arc<AtomicBool>,
}

impl Halt {
    /// Create a fresh, armed `Halt` for a new session.
    pub fn new() -> Self {
        Self {
            kill_switch: CancellationToken::new(),
            barge_in: Arc::new(Notify::new()),
            barge_in_active: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Fire the barge-in signal.
    ///
    /// Sets the `barge_in_active` flag and notifies all waiters.
    /// Safe to call redundantly — will not double-trigger if already active.
    pub fn trigger_barge_in(&self) {
        if !self.barge_in_active.swap(true, Ordering::SeqCst) {
            tracing::debug!(target: "halt", "⚡ BARGE-IN triggered");
            self.barge_in.notify_waiters();
        }
    }

    /// Reset the barge-in state after the pipeline has handled the interruption.
    ///
    /// Must be called by the session orchestrator after the Brain and TTS
    /// tasks have been cleanly cancelled and queues have been flushed.
    pub fn reset_barge_in(&self) {
        self.barge_in_active.store(false, Ordering::SeqCst);
        tracing::debug!(target: "halt", "🔄 BARGE-IN reset — listening again");
    }

    /// Returns `true` if a barge-in is currently being processed.
    #[inline]
    pub fn is_barge_in_active(&self) -> bool {
        self.barge_in_active.load(Ordering::SeqCst)
    }

    /// Trigger the KillSwitch — initiate full session shutdown.
    ///
    /// All tasks `select!`-ing on `kill_switch.cancelled()` will unblock.
    pub fn decommission(&self) {
        tracing::info!(target: "halt", "🔴 KillSwitch activated — session decommissioning");
        self.kill_switch.cancel();
    }
}

impl Default for Halt {
    fn default() -> Self {
        Self::new()
    }
}

// ── Unit Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barge_in_sets_active_flag() {
        let proto = Halt::new();
        assert!(!proto.is_barge_in_active());
        proto.trigger_barge_in();
        assert!(proto.is_barge_in_active());
    }

    #[test]
    fn reset_clears_active_flag() {
        let proto = Halt::new();
        proto.trigger_barge_in();
        proto.reset_barge_in();
        assert!(!proto.is_barge_in_active());
    }

    #[test]
    fn kill_switch_propagates() {
        let proto = Halt::new();
        let child = proto.kill_switch.child_token();
        assert!(!child.is_cancelled());
        proto.decommission();
        assert!(child.is_cancelled());
    }

    #[tokio::test]
    async fn barge_in_notify_wakes_waiter() {
        let proto = Arc::new(Halt::new());
        let clone = proto.clone();

        let waiter = tokio::spawn(async move {
            clone.barge_in.notified().await;
        });

        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
        proto.trigger_barge_in();
        waiter.await.expect("waiter should complete");
    }
}
