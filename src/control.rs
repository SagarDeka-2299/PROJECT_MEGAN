//! # `control` — stop / continue / restart the reply path
//!
//! One [`Control`] governs every queue of the reply path (brain → voice →
//! speaker). Stages don't track barge-ins themselves: they read from
//! [`Pipe`]s, and the pipes obey the control.
//!
//! | call | effect |
//! |---|---|
//! | [`stop`](Control::stop) | receivers wait; items stay queued; the instant is kept (the cut) |
//! | [`resume`](Control::resume) | receivers go on with what was queued |
//! | [`restart`](Control::restart) | everything queued or in flight is dropped: start with zero items |
//!
//! Every item is stamped with the **run** it was sent in; a restart starts a
//! new run, so older items are skipped on receipt and work holding one
//! ([`Stamped::restarted`]) knows to stop.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct State {
    run: u64,
    stopped_at: Option<Instant>,
}

/// The reply path's control plane (cheap to share).
#[derive(Debug, Clone, Default)]
pub struct Control(Arc<watch::Sender<State>>);

impl Control {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop the reply path here and now. `true` if it was running.
    pub fn stop(&self) -> bool {
        self.0.send_if_modified(|s| s.stopped_at.is_none() && s.stopped_at.replace(Instant::now()).is_none())
    }

    /// Continue from where it stopped. `true` if it was stopped.
    pub fn resume(&self) -> bool {
        self.0.send_if_modified(|s| s.stopped_at.take().is_some())
    }

    /// Drop everything queued or in flight and start empty (a new run).
    pub fn restart(&self) {
        self.0.send_modify(|s| *s = State { run: s.run + 1, stopped_at: None });
    }

    /// The current run: items stamped with an older one are stale.
    pub fn run(&self) -> u64 {
        self.0.borrow().run
    }

    /// When the path was stopped, while it is.
    pub fn stopped_at(&self) -> Option<Instant> {
        self.0.borrow().stopped_at
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped_at().is_some()
    }

    /// Resolves once the path is stopped.
    pub async fn stopped(&self) {
        let _ = self.0.subscribe().wait_for(|s| s.stopped_at.is_some()).await;
    }

    /// Resolves once the path runs (not stopped).
    pub async fn running(&self) {
        let _ = self.0.subscribe().wait_for(|s| s.stopped_at.is_none()).await;
    }

    /// Resolves once a restart happened after run `since`.
    pub async fn restarted(&self, since: u64) {
        let _ = self.0.subscribe().wait_for(|s| s.run != since).await;
    }

    /// A queue on the reply path, governed by this control.
    pub fn pipe<T>(&self, capacity: usize) -> (PipeTx<T>, PipeRx<T>) {
        let (tx, rx) = mpsc::channel(capacity);
        (PipeTx { tx, ctl: self.clone() }, PipeRx { rx, ctl: self.clone() })
    }
}

/// An item with the run it belongs to.
pub struct Stamped<T> {
    pub item: T,
    pub run: u64,
    ctl: Control,
}

impl<T> Stamped<T> {
    /// A restart dropped this item's run.
    pub fn is_stale(&self) -> bool {
        self.ctl.run() != self.run
    }

    /// Resolves once a restart drops this item's run (for work in flight).
    pub async fn restarted(&self) {
        self.ctl.restarted(self.run).await
    }

    pub fn into_inner(self) -> T {
        self.item
    }
}

impl<T> Deref for Stamped<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.item
    }
}

impl<T> DerefMut for Stamped<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.item
    }
}

pub struct PipeTx<T> {
    tx: mpsc::Sender<(u64, T)>,
    ctl: Control,
}

impl<T> Clone for PipeTx<T> {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone(), ctl: self.ctl.clone() }
    }
}

impl<T> PipeTx<T> {
    /// Queue `item` in the current run (waits while the pipe is full).
    pub async fn send(&self, item: T) -> Result<(), T> {
        self.send_in(self.ctl.run(), item).await
    }

    /// Queue `item` as part of run `run` (work carrying an older stamp is dropped).
    pub async fn send_in(&self, run: u64, item: T) -> Result<(), T> {
        self.tx.send((run, item)).await.map_err(|e| e.0 .1)
    }

    pub fn try_send(&self, item: T) -> Result<(), T> {
        self.tx.try_send((self.ctl.run(), item)).map_err(|e| e.into_inner().1)
    }
}

pub struct PipeRx<T> {
    rx: mpsc::Receiver<(u64, T)>,
    ctl: Control,
}

impl<T> PipeRx<T> {
    /// The next current-run item: waits while stopped, skips stale ones.
    /// `None` once every sender is gone.
    pub async fn recv(&mut self) -> Option<Stamped<T>> {
        loop {
            self.ctl.running().await;
            let (run, item) = self.rx.recv().await?;
            if run == self.ctl.run() {
                return Some(Stamped { item, run, ctl: self.ctl.clone() });
            }
        }
    }

    /// Drop everything queued now (e.g. right after a restart).
    pub fn drain(&mut self) -> usize {
        let mut n = 0;
        while self.rx.try_recv().is_ok() {
            n += 1;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_pipe_holds_while_stopped_and_starts_empty_after_a_restart() {
        let ctl = Control::new();
        let (tx, mut rx) = ctl.pipe::<u32>(8);
        tx.send(1).await.unwrap();
        assert!(ctl.stop() && !ctl.stop(), "one stop at a time");
        tx.send(2).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv()).await.is_err(), "stopped: nothing comes out");
        assert!(ctl.resume());
        assert_eq!(*rx.recv().await.unwrap(), 1, "continue: in order");
        let two = rx.recv().await.unwrap();
        tx.send(3).await.unwrap();
        ctl.restart();
        assert!(two.is_stale(), "work in flight learns of the restart");
        tx.send(4).await.unwrap();
        assert_eq!(*rx.recv().await.unwrap(), 4, "restart: zero items left from before");
    }
}
