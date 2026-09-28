//! # `vesper-observe` — the agent bridge: the session over WebSocket
//!
//! **Observe** (always): watch live calls — the built-in web dashboard
//! (`GET /` on the same port), a notebook, a log shipper. **Control**
//! (opt-in): an external agent steers the call through the session's
//! [`Director`]. The host starts one [`Server`] and [`Server::attach`]es each
//! call; clients stay connected across calls.
//!
//! Server → client, one JSON object per text frame, tagged by `kind`:
//!
//! | `kind` | when | payload |
//! |---|---|---|
//! | `hello` | first, on connect | `control`: whether commands are accepted |
//! | `idle` | on connect / after a call, while no call runs | — |
//! | `call_started` | a call was attached | — |
//! | `snapshot` | on attach, then at most every 100 ms while it changes | `snapshot`: [`vesper::Snapshot`] |
//! | `event` | every session event (a late joiner first gets the call's lifecycle events so far) | `seq`, `t_ms`, `event`: `{type, data}` ([`vesper::SessionEvent`]) |
//! | `call_ended` | the call was detached | — |
//! | `ack` / `error` | the answer to a command | `op` / `message` |
//!
//! Client → server commands (only with `control` on), tagged by `op`:
//!
//! ```json
//! {"op": "interrupt"}
//! {"op": "insert_event",  "text": "The taxi has arrived."}
//! {"op": "insert_speech", "text": "Your order is confirmed."}
//! {"op": "insert_sound",  "pcm_base64": "<i16 LE mono>", "sample_rate": 16000}
//! {"op": "cache_answer",  "question": "When does the shop open?", "answer": "At nine."}
//! {"op": "clear_cache"}
//! ```
//!
//! Semantics are the [`Director`]'s: inserts queue behind what is being
//! delivered; `interrupt` is a barge-in. Transcripts are sensitive and control
//! drives the conversation: bind to loopback unless the network is trusted.

use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use vesper::audio::i16_bytes_to_f32;
use vesper::{Director, Observer, Snapshot, Stamped};

/// Fastest snapshot rate per client.
const SNAPSHOT_EVERY: Duration = Duration::from_millis(100);

/// The live dashboard, served at `GET /`.
const DASHBOARD: &str = include_str!("dashboard.html");

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Frame<'a> {
    Hello { control: bool },
    Idle,
    CallStarted,
    Snapshot { snapshot: &'a Snapshot },
    Event(&'a Stamped),
    CallEnded,
    Ack { op: &'a str },
    Error { message: String },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Command {
    Interrupt,
    InsertEvent { text: String },
    InsertSpeech { text: String },
    InsertSound { pcm_base64: String, sample_rate: u32 },
    CacheAnswer { question: String, answer: String },
    ClearCache,
}

/// The call being streamed.
#[derive(Clone)]
struct Call {
    observer: Observer,
    director: Director,
}

/// A running WebSocket endpoint. Dropping it stops accepting and closes
/// every client.
pub struct Server {
    call: watch::Sender<Option<Call>>,
    addr: SocketAddr,
    accept: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Listen on `addr` (e.g. `127.0.0.1:7878`; port 0 picks one). With
    /// `control`, clients may also send commands.
    pub async fn bind(addr: &str, control: bool) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        if !addr.ip().is_loopback() {
            warn!(target: "observe", %addr, control, "observability server is reachable from the network — it streams transcripts");
        }
        let call = watch::Sender::new(None);
        let calls = call.clone();
        let accept = tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                let calls = calls.subscribe();
                tokio::spawn(async move {
                    if let Err(e) = route(stream, calls, control).await {
                        info!(target: "observe", %peer, "client left: {e:#}");
                    }
                });
            }
        });
        info!(target: "observe", %addr, control, "🔭 observability server listening");
        Ok(Self { call, addr, accept })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stream this call to every client (replaces any previous call).
    pub fn attach(&self, observer: Observer, director: Director) {
        self.call.send_replace(Some(Call { observer, director }));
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

/// A WebSocket upgrade goes to [`serve`]; any other request gets the
/// dashboard page (`/`) or a 404.
async fn route(mut stream: TcpStream, calls: watch::Receiver<Option<Call>>, control: bool) -> anyhow::Result<()> {
    let mut head = [0u8; 4096];
    let n = stream.peek(&mut head).await?;
    let head = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
    if head.contains("upgrade: websocket") {
        return serve(stream, calls, control).await;
    }
    let path = head.split_whitespace().nth(1).unwrap_or("/");
    let (status, body) = if path == "/" || path.starts_with("/?") { ("200 OK", DASHBOARD) } else { ("404 Not Found", "not found") };
    let mut discard = vec![0u8; n];
    stream.read_exact(&mut discard).await?; // the request we peeked
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).await?;
    Ok(stream.shutdown().await?)
}

fn text(frame: Frame) -> Message {
    Message::text(serde_json::to_string(&frame).unwrap_or_default())
}

async fn serve(stream: TcpStream, mut calls: watch::Receiver<Option<Call>>, control: bool) -> anyhow::Result<()> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut tx, mut rx) = ws.split();
    tx.send(text(Frame::Hello { control })).await?;

    loop {
        let Some(call) = calls.borrow_and_update().clone() else {
            tx.send(text(Frame::Idle)).await?;
            loop {
                tokio::select! {
                    r = calls.changed() => { if r.is_err() { return Ok(()) } break }
                    msg = rx.next() => match msg {
                        Some(Ok(Message::Text(_))) => tx.send(text(Frame::Error { message: "no call is running".into() })).await?,
                        Some(Ok(_)) => {}
                        _ => return Ok(()),
                    },
                }
            }
            continue;
        };
        // Subscribe before reading the history, then skip what it already had.
        let (mut events, mut snapshot) = (call.observer.events(), call.observer.snapshot());
        tx.send(text(Frame::CallStarted)).await?;
        let first = snapshot.borrow_and_update().clone();
        tx.send(text(Frame::Snapshot { snapshot: &first })).await?;
        let mut seen = 0;
        for past in call.observer.recent() {
            seen = past.seq;
            tx.send(text(Frame::Event(&past))).await?;
        }
        let mut tick = tokio::time::interval(SNAPSHOT_EVERY);
        loop {
            tokio::select! {
                r = calls.changed() => {
                    tx.send(text(Frame::CallEnded)).await?;
                    if r.is_err() { return Ok(()) }
                    break;
                }
                ev = events.recv() => match ev {
                    Ok(stamped) if stamped.seq > seen => tx.send(text(Frame::Event(&stamped))).await?,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {} // unreachable: `call` holds a sender
                },
                _ = tick.tick() => if snapshot.has_changed().unwrap_or(false) {
                    let snap = snapshot.borrow_and_update().clone();
                    tx.send(text(Frame::Snapshot { snapshot: &snap })).await?;
                },
                msg = rx.next() => match msg {
                    Some(Ok(Message::Text(cmd))) => tx.send(command(&call.director, control, &cmd).await).await?,
                    Some(Ok(_)) => {}
                    _ => return Ok(()),
                },
            }
        }
    }
}

/// Run one client command; the reply frame says how it went.
async fn command(director: &Director, control: bool, json: &str) -> Message {
    if !control {
        return text(Frame::Error { message: "control is off ([observe] control = true enables it)".into() });
    }
    let cmd = match serde_json::from_str::<Command>(json) {
        Ok(cmd) => cmd,
        Err(e) => return text(Frame::Error { message: format!("bad command: {e}") }),
    };
    let (op, result) = match cmd {
        Command::Interrupt => {
            director.interrupt();
            ("interrupt", Ok(()))
        }
        Command::InsertEvent { text } => ("insert_event", director.insert_event(text).await.map_err(|e| e.to_string())),
        Command::InsertSpeech { text } => ("insert_speech", director.insert_speech(text).await.map_err(|e| e.to_string())),
        Command::InsertSound { pcm_base64, sample_rate } => {
            let result = match base64::engine::general_purpose::STANDARD.decode(pcm_base64.as_bytes()) {
                Ok(bytes) => director.insert_sound(i16_bytes_to_f32(&bytes), sample_rate).await.map_err(|e| e.to_string()),
                Err(e) => Err(format!("pcm_base64: {e}")),
            };
            ("insert_sound", result)
        }
        Command::CacheAnswer { question, answer } => ("cache_answer", director.cache_answer(question, answer).await.map_err(|e| e.to_string())),
        Command::ClearCache => ("clear_cache", director.clear_cache().map_err(|e| e.to_string())),
    };
    match result {
        Ok(()) => text(Frame::Ack { op }),
        Err(message) => text(Frame::Error { message }),
    }
}
