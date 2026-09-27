//! # `vesper-observe` — the session, as JSON over WebSocket
//!
//! Lets any other platform (a web dashboard, a notebook, a log shipper) watch
//! live calls. The host starts one [`Server`] and [`Server::attach`]es each
//! call's [`Observer`]; clients stay connected across calls.
//!
//! Every WebSocket text frame is one JSON object, tagged by `kind`:
//!
//! | `kind` | when | payload |
//! |---|---|---|
//! | `idle` | on connect / after a call, while no call runs | — |
//! | `call_started` | a call was attached | — |
//! | `snapshot` | on attach, then at most every 100 ms while it changes | `snapshot`: [`vesper::Snapshot`] |
//! | `event` | every session event | `t_ms`, `event`: `{type, data}` ([`vesper::SessionEvent`]) |
//! | `call_ended` | the call was detached | — |
//!
//! Transcripts are sensitive: bind to loopback unless the network is trusted.

use std::net::SocketAddr;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use vesper::{Observer, Snapshot, Stamped};

/// Fastest snapshot rate per client.
const SNAPSHOT_EVERY: Duration = Duration::from_millis(100);

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Frame<'a> {
    Idle,
    CallStarted,
    Snapshot { snapshot: &'a Snapshot },
    Event(&'a Stamped),
    CallEnded,
}

/// A running WebSocket endpoint. Dropping it stops accepting and closes
/// every client.
pub struct Server {
    call: watch::Sender<Option<Observer>>,
    addr: SocketAddr,
    accept: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Listen on `addr` (e.g. `127.0.0.1:7878`; port 0 picks one).
    pub async fn bind(addr: &str) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        if !addr.ip().is_loopback() {
            warn!(target: "observe", %addr, "observability server is reachable from the network — it streams transcripts");
        }
        let call = watch::Sender::new(None);
        let calls = call.clone();
        let accept = tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                let calls = calls.subscribe();
                tokio::spawn(async move {
                    if let Err(e) = serve(stream, calls).await {
                        info!(target: "observe", %peer, "client left: {e:#}");
                    }
                });
            }
        });
        info!(target: "observe", %addr, "🔭 observability server listening");
        Ok(Self { call, addr, accept })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stream this call to every client (replaces any previous call).
    pub fn attach(&self, observer: Observer) {
        self.call.send_replace(Some(observer));
    }

    pub fn detach(&self) {
        self.call.send_replace(None);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

async fn serve(stream: TcpStream, mut calls: watch::Receiver<Option<Observer>>) -> anyhow::Result<()> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut tx, mut rx) = ws.split();
    let send = |frame: Frame| Message::text(serde_json::to_string(&frame).unwrap_or_default());

    loop {
        let Some(call) = calls.borrow_and_update().clone() else {
            tx.send(send(Frame::Idle)).await?;
            tokio::select! {
                r = calls.changed() => { if r.is_err() { return Ok(()) } continue }
                msg = rx.next() => match msg { Some(Ok(_)) => continue, _ => return Ok(()) },
            }
        };
        let (mut events, mut snapshot) = (call.events(), call.snapshot());
        tx.send(send(Frame::CallStarted)).await?;
        let first = snapshot.borrow_and_update().clone();
        tx.send(send(Frame::Snapshot { snapshot: &first })).await?;
        let mut tick = tokio::time::interval(SNAPSHOT_EVERY);
        loop {
            tokio::select! {
                r = calls.changed() => {
                    tx.send(send(Frame::CallEnded)).await?;
                    if r.is_err() { return Ok(()) }
                    break;
                }
                ev = events.recv() => match ev {
                    Ok(stamped) => tx.send(send(Frame::Event(&stamped))).await?,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {} // unreachable: `call` holds a sender
                },
                _ = tick.tick() => if snapshot.has_changed().unwrap_or(false) {
                    let snap = snapshot.borrow_and_update().clone();
                    tx.send(send(Frame::Snapshot { snapshot: &snap })).await?;
                },
                msg = rx.next() => match msg { Some(Ok(_)) => {}, _ => return Ok(()) },
            }
        }
    }
}
