//! # `vesper-observe` — the remote protocol: calls over WebSocket
//!
//! `vesperd`'s door for other machines: the web app (`web/`), a notebook, a
//! log shipper, an external agent. **Observe** (always): watch live calls.
//! **Control** (opt-in): start / end calls on the *browser's* mic + speaker,
//! and steer them through the session's [`Director`]. The host starts one
//! [`Server`] and [`Server::attach`]es each call; clients stay connected
//! across calls. There is no auth: transcripts stream and control drives the
//! conversation, so bind beyond loopback only on a trusted network.
//!
//! Server → client, one JSON object per text frame, tagged by `kind`:
//!
//! | `kind` | when | payload |
//! |---|---|---|
//! | `hello` | first, on connect | `control`: whether commands are accepted |
//! | `idle` | on connect / after a call, while no call runs | — |
//! | `call_started` | a call was attached | `audio`: `{input_rate, output_rate}` to the client whose `start_call` it is, else `null` |
//! | `snapshot` | on attach, then at most every 100 ms while it changes | `snapshot`: [`vesper::Snapshot`] |
//! | `event` | every session event (a late joiner first gets the call's lifecycle events so far) | `seq`, `t_ms`, `event`: `{type, data}` ([`vesper::SessionEvent`]) |
//! | `call_ended` | the call was detached | — |
//! | `ack` / `error` | the answer to a command, or a host [`Server::notice`] | `op` / `message` |
//! | `usage` | on connect and whenever the host publishes it ([`Server::usage`]) | `usage`: provider usage (tokens, cost, audio time) |
//!
//! Plain HTTP `GET /audio/<call>/<id>.wav` serves the recorded audio of a
//! provider call (see [`Server::serve_audio`]); anything else is told where
//! the web app is.
//!
//! Client → server commands (only with `control` on), tagged by `op`:
//!
//! ```json
//! {"op": "start_call"}
//! {"op": "end_call"}
//! {"op": "interrupt"}
//! {"op": "insert_event",  "text": "The taxi has arrived."}
//! {"op": "insert_speech", "text": "Your order is confirmed."}
//! {"op": "insert_sound",  "pcm_base64": "<i16 LE mono>", "sample_rate": 16000}
//! {"op": "cache_answer",  "question": "When does the shop open?", "answer": "At nine."}
//! {"op": "clear_cache"}
//! ```
//!
//! `start_call` / `end_call` go to the host as a [`Request`] (see
//! [`Server::requests`]). **Audio** (binary frames, only for the client whose
//! `start_call` started the call): the client sends its mic as i16 LE mono PCM
//! at `input_rate`; the server sends the reply at `output_rate`, paced in real
//! time. On a `barge_in` event the client drops what it has queued. Closing
//! the socket ends the call.
//!
//! The other commands follow the [`Director`]'s semantics: inserts queue
//! behind what is being delivered; `interrupt` is a barge-in.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use vesper::audio::i16_bytes_to_f32;
use vesper::{Director, Observer, Snapshot, Stamped};

/// Answers `GET /api/…` (the path, query included) with JSON; `None`: 404.
/// Runs off the async threads.
pub type Api = Arc<dyn Fn(&str) -> Option<serde_json::Value> + Send + Sync>;

/// Fastest snapshot rate per client.
const SNAPSHOT_EVERY: Duration = Duration::from_millis(100);

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Frame<'a> {
    Hello { control: bool },
    Idle,
    CallStarted { audio: Option<Rates> },
    Snapshot { snapshot: &'a Snapshot },
    Event(&'a Stamped),
    CallEnded,
    Usage { usage: &'a serde_json::Value },
    /// The enrolled voice: `{"enrolled": bool, "seconds": f32, "fillers": [...]}`.
    Voice { voice: &'a serde_json::Value },
    /// What the web app may see and change (only with `control` on).
    Settings { settings: &'a serde_json::Value },
    /// What checking a model found.
    Checked { check: &'a serde_json::Value },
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

/// What a client asks of the host, which owns the call lifecycle.
#[derive(Debug)]
pub enum Request {
    /// Start a call on this client's audio. Keep `audio` for the call's
    /// lifetime; dropping it tells the client the call is not its own.
    /// `flow`: the call flow it follows (none: an open conversation).
    StartCall { audio: AudioLink, flow: Option<String> },
    EndCall,
    /// Enroll the user's voice from this recording (mono, 16 kHz).
    Enroll { pcm: Vec<f32> },
    ForgetVoice,
    /// Speak `text` in the user's cloned voice and keep it as a filler.
    AddFiller { text: String },
    RemoveFiller { id: u64 },
    /// Change the config (for the next call).
    SaveSettings { settings: serde_json::Value },
    /// Try this model with these unsaved settings (`preview`: only speak a
    /// sample in its voice); [`Server::checked`] answers.
    CheckModel { id: String, provider: String, model: serde_json::Value, settings: serde_json::Value, preview: bool },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum HostOp {
    StartCall {
        #[serde(default)]
        flow: Option<String>,
    },
    EndCall,
    /// `pcm`: base64 of i16 LE mono at 16 kHz.
    Enroll { pcm: String },
    ForgetVoice,
    AddFiller { text: String },
    RemoveFiller { id: u64 },
    SaveSettings { settings: serde_json::Value },
    CheckModel {
        id: String,
        provider: String,
        model: serde_json::Value,
        settings: serde_json::Value,
        #[serde(default)]
        preview: bool,
    },
}

/// The browser's side of a call: its mic in (unbounded — never dropped or
/// waited on), the reply out (i16 LE mono PCM). `mic` closes when the client
/// goes away.
#[derive(Debug)]
pub struct AudioLink {
    pub mic: mpsc::UnboundedReceiver<Vec<u8>>,
    pub speaker: mpsc::Sender<Vec<u8>>,
}

/// PCM rates of a call on browser audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rates {
    pub input_rate: u32,
    pub output_rate: u32,
}

/// The client's ends of an [`AudioLink`].
struct Pipe {
    mic: mpsc::UnboundedSender<Vec<u8>>,
    speaker: mpsc::Receiver<Vec<u8>>,
}

/// Reply frames buffered toward the browser (~2 s of 40 ms frames).
const AUDIO_QUEUE: usize = 50;

/// The call being streamed.
#[derive(Clone)]
struct Call {
    observer: Observer,
    director: Director,
    audio: Option<Rates>,
}

/// A running WebSocket endpoint. Dropping it stops accepting and closes
/// every client.
pub struct Server {
    call: watch::Sender<Option<Call>>,
    notices: broadcast::Sender<Notice>,
    usage: watch::Sender<Option<serde_json::Value>>,
    voice: watch::Sender<Option<serde_json::Value>>,
    settings: watch::Sender<Option<serde_json::Value>>,
    /// Where recorded audio is served from (`GET /audio/…`).
    audio_dir: Arc<std::sync::OnceLock<std::path::PathBuf>>,
    /// Where the enrolled voice's recording is served from (`GET /voice/enroll.wav`).
    voice_dir: Arc<std::sync::OnceLock<std::path::PathBuf>>,
    api: Arc<std::sync::OnceLock<Api>>,
    requests: Option<mpsc::UnboundedReceiver<Request>>,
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
        let (notices, _) = broadcast::channel(16);
        let usage = watch::Sender::new(None);
        let voice = watch::Sender::new(None);
        let settings = watch::Sender::new(None);
        let audio_dir: Arc<std::sync::OnceLock<std::path::PathBuf>> = Arc::default();
        let voice_dir: Arc<std::sync::OnceLock<std::path::PathBuf>> = Arc::default();
        let api: Arc<std::sync::OnceLock<Api>> = Arc::default();
        let (req_tx, requests) = mpsc::unbounded_channel();
        let (calls, notes, usages, voices, sets, dir, vdir, apis) = (call.clone(), notices.clone(), usage.clone(), voice.clone(), settings.clone(), audio_dir.clone(), voice_dir.clone(), api.clone());
        let accept = tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                let client = Client { calls: calls.subscribe(), notices: notes.subscribe(), usage: usages.subscribe(), voice: voices.subscribe(), settings: sets.subscribe(), requests: req_tx.clone(), control };
                let (dir, vdir, apis) = (dir.clone(), vdir.clone(), apis.clone());
                tokio::spawn(async move {
                    if let Err(e) = route(stream, client, dir, vdir, apis).await {
                        info!(target: "observe", %peer, "client left: {e:#}");
                    }
                });
            }
        });
        info!(target: "observe", %addr, control, "🔭 observability server listening");
        Ok(Self { call, notices, usage, voice, settings, audio_dir, voice_dir, api, requests: Some(requests), addr, accept })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stream this call to every client (replaces any previous call).
    /// `audio`: the call runs on the browser audio of the client that asked.
    pub fn attach(&self, observer: Observer, director: Director, audio: Option<Rates>) {
        self.call.send_replace(Some(Call { observer, director, audio }));
    }

    pub fn detach(&self) {
        self.call.send_replace(None);
    }

    /// Clients' `start_call` / `end_call` requests (only the first caller gets them).
    pub fn requests(&mut self) -> Option<mpsc::UnboundedReceiver<Request>> {
        self.requests.take()
    }

    /// Publish provider usage to every client (the latest value is also sent
    /// to clients that connect later).
    pub fn usage(&self, usage: serde_json::Value) {
        self.usage.send_replace(Some(usage));
    }

    /// Publish the enrolled voice's status to every client (and to later ones).
    pub fn voice(&self, voice: serde_json::Value) {
        self.voice.send_replace(Some(voice));
    }

    /// Publish the settings to every client that may change them (and to later ones).
    pub fn settings(&self, settings: serde_json::Value) {
        self.settings.send_replace(Some(settings));
    }

    /// Serve `GET /voice/enroll.wav` (the enrolled voice's recording) from `dir`.
    pub fn serve_voice(&self, dir: std::path::PathBuf) {
        let _ = self.voice_dir.set(dir);
    }

    /// Answer `GET /api/…` with `api`.
    pub fn serve_api(&self, api: Api) {
        let _ = self.api.set(api);
    }

    /// Serve `GET /audio/<call>/<file>.wav` from `dir` (the trace store's audio).
    pub fn serve_audio(&self, dir: std::path::PathBuf) {
        let _ = self.audio_dir.set(dir);
    }

    /// Tell every client something the host did not ack (e.g. why a
    /// requested call could not start); sent as an `error` frame.
    pub fn notice(&self, message: impl Into<String>) {
        let _ = self.notices.send(Notice::Error(message.into()));
    }

    /// Tell the clients what checking a model found.
    pub fn checked(&self, check: serde_json::Value) {
        let _ = self.notices.send(Notice::Checked(check));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// One connection's view of the server.
struct Client {
    calls: watch::Receiver<Option<Call>>,
    notices: broadcast::Receiver<Notice>,
    usage: watch::Receiver<Option<serde_json::Value>>,
    voice: watch::Receiver<Option<serde_json::Value>>,
    settings: watch::Receiver<Option<serde_json::Value>>,
    requests: mpsc::UnboundedSender<Request>,
    control: bool,
}

impl Client {
    /// Answer a `start_call` / `end_call`; `None` for any other command. A
    /// start leaves this client's ends of the audio link in `pipe`.
    fn host(&self, json: &str, pipe: &mut Option<Pipe>) -> Option<Message> {
        let op = serde_json::from_str::<HostOp>(json).ok()?;
        if !self.control {
            return Some(text(Frame::Error { message: CONTROL_OFF.into() }));
        }
        let (op, req) = match op {
            HostOp::StartCall { flow } => {
                let (mic_tx, mic) = mpsc::unbounded_channel();
                let (speaker, speaker_rx) = mpsc::channel(AUDIO_QUEUE);
                *pipe = Some(Pipe { mic: mic_tx, speaker: speaker_rx });
                ("start_call", Request::StartCall { audio: AudioLink { mic, speaker }, flow })
            }
            HostOp::EndCall => ("end_call", Request::EndCall),
            HostOp::Enroll { pcm } => {
                use base64::Engine;
                match base64::engine::general_purpose::STANDARD.decode(pcm) {
                    Ok(bytes) => ("enroll", Request::Enroll { pcm: i16_bytes_to_f32(&bytes) }),
                    Err(e) => return Some(text(Frame::Error { message: format!("enroll: bad audio: {e}") })),
                }
            }
            HostOp::ForgetVoice => ("forget_voice", Request::ForgetVoice),
            HostOp::AddFiller { text } => ("add_filler", Request::AddFiller { text }),
            HostOp::RemoveFiller { id } => ("remove_filler", Request::RemoveFiller { id }),
            HostOp::SaveSettings { settings } => ("save_settings", Request::SaveSettings { settings }),
            HostOp::CheckModel { id, provider, model, settings, preview } => ("check_model", Request::CheckModel { id, provider, model, settings, preview }),
        };
        Some(match self.requests.send(req) {
            Ok(()) => text(Frame::Ack { op }),
            Err(_) => text(Frame::Error { message: "the host is not taking requests".into() }),
        })
    }
}

/// The reply's next PCM for the call's audio owner; pending otherwise.
async fn speaker(pipe: Option<&mut Pipe>) -> Option<Vec<u8>> {
    match pipe {
        Some(p) => p.speaker.recv().await,
        None => std::future::pending().await,
    }
}

/// Sent to every client, whatever it is doing.
#[derive(Clone)]
enum Notice {
    Error(String),
    Checked(serde_json::Value),
}

fn noted(note: Notice) -> Message {
    match note {
        Notice::Error(message) => text(Frame::Error { message }),
        Notice::Checked(check) => text(Frame::Checked { check: &check }),
    }
}

const CONTROL_OFF: &str = "control is off ([observe] control = true enables it)";

/// A notice, or pending forever once the host is gone.
async fn notice(rx: &mut broadcast::Receiver<Notice>) -> Notice {
    loop {
        match rx.recv().await {
            Ok(message) => return message,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// A WebSocket upgrade goes to [`serve`]; `GET /audio/…` gets a recorded WAV;
/// anything else is told where the web app is.
async fn route(
    mut stream: TcpStream,
    client: Client,
    audio_dir: Arc<std::sync::OnceLock<std::path::PathBuf>>,
    voice_dir: Arc<std::sync::OnceLock<std::path::PathBuf>>,
    api: Arc<std::sync::OnceLock<Api>>,
) -> anyhow::Result<()> {
    let mut head = [0u8; 4096];
    let n = stream.peek(&mut head).await?;
    let head = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
    if head.contains("upgrade: websocket") {
        return serve(stream, client).await;
    }
    let mut discard = vec![0u8; n];
    stream.read_exact(&mut discard).await?; // the request we peeked
    // The request line keeps its case (ids, query); only the headers were lowered.
    let path = String::from_utf8_lossy(&discard).split_whitespace().nth(1).unwrap_or("/").to_string();
    if let (true, Some(api)) = (path.starts_with("/api/"), api.get().cloned()) {
        let (status, body) = match tokio::task::spawn_blocking({ let path = path.clone(); move || api(&path) }).await? {
            Some(json) => ("200 OK", json.to_string()),
            None => ("404 Not Found", "null".into()),
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await?;
        return Ok(stream.shutdown().await?);
    }
    // The enrolled voice and its fillers change in place: never cached.
    if let Some(file) = voice_file(voice_dir.get(), &path).or_else(|| audio_file(audio_dir.get(), &path)) {
        let wav = tokio::fs::read(&file).await?;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            wav.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(&wav).await?;
        return Ok(stream.shutdown().await?);
    }
    let body = "vesperd speaks WebSocket here: open the VESPER web app (web/index.html) and connect it to ws://<this host>:<port>\n";
    let reply = format!(
        "HTTP/1.1 426 Upgrade Required\r\nUpgrade: websocket\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).await?;
    Ok(stream.shutdown().await?)
}

fn text(frame: Frame) -> Message {
    Message::text(serde_json::to_string(&frame).unwrap_or_default())
}

/// `/voice/enroll.wav` or `/voice/fillers/<id>.wav` under `dir`, if that file exists.
fn voice_file(dir: Option<&std::path::PathBuf>, path: &str) -> Option<std::path::PathBuf> {
    let path = path.split('?').next()?;
    let file = match path.strip_prefix("/voice/")? {
        "enroll.wav" => "enroll.wav".to_string(),
        rest => {
            let id = rest.strip_prefix("fillers/")?.strip_suffix(".wav")?;
            (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| format!("fillers/{id}.wav"))?
        }
    };
    dir.map(|d| d.join(file)).filter(|p| p.is_file())
}

/// `/audio/<call>/<id>.wav` under `dir`, if that file exists (no escaping it).
fn audio_file(dir: Option<&std::path::PathBuf>, path: &str) -> Option<std::path::PathBuf> {
    let rest = path.strip_prefix("/audio/")?;
    let ok = |s: &str| !s.is_empty() && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    let (call, file) = rest.split_once('/')?;
    (ok(call) && ok(file) && file.ends_with(".wav")).then(|| dir.map(|d| d.join(call).join(file))).flatten().filter(|p| p.is_file())
}

async fn serve(stream: TcpStream, mut client: Client) -> anyhow::Result<()> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut tx, mut rx) = ws.split();
    let control = client.control;
    tx.send(text(Frame::Hello { control })).await?;
    let usage = client.usage.borrow_and_update().clone();
    if let Some(usage) = usage {
        tx.send(text(Frame::Usage { usage: &usage })).await?;
    }
    let voice = client.voice.borrow_and_update().clone();
    if let Some(voice) = voice {
        tx.send(text(Frame::Voice { voice: &voice })).await?;
    }
    let settings = client.settings.borrow_and_update().clone().filter(|_| control);
    if let Some(settings) = settings {
        tx.send(text(Frame::Settings { settings: &settings })).await?;
    }
    // Our ends of the link from our last `start_call`, until a call starts.
    let mut pending: Option<Pipe> = None;

    loop {
        let Some(call) = client.calls.borrow_and_update().clone() else {
            tx.send(text(Frame::Idle)).await?;
            loop {
                tokio::select! {
                    r = client.calls.changed() => { if r.is_err() { return Ok(()) } break }
                    note = notice(&mut client.notices) => tx.send(noted(note)).await?,
                    Ok(()) = client.usage.changed() => {
                        let usage = client.usage.borrow_and_update().clone().unwrap_or_default();
                        tx.send(text(Frame::Usage { usage: &usage })).await?
                    }
                    Ok(()) = client.voice.changed() => {
                        let voice = client.voice.borrow_and_update().clone().unwrap_or_default();
                        tx.send(text(Frame::Voice { voice: &voice })).await?
                    }
                    Ok(()) = client.settings.changed(), if control => {
                        let settings = client.settings.borrow_and_update().clone().unwrap_or_default();
                        tx.send(text(Frame::Settings { settings: &settings })).await?
                    }
                    msg = rx.next() => match msg {
                        Some(Ok(Message::Text(cmd))) => {
                            let reply = client.host(&cmd, &mut pending).unwrap_or_else(|| text(Frame::Error { message: "no call is running".into() }));
                            tx.send(reply).await?
                        }
                        Some(Ok(_)) => {}
                        _ => return Ok(()),
                    },
                }
            }
            continue;
        };
        // Subscribe before reading the history, then skip what it already had.
        let (mut events, mut snapshot) = (call.observer.events(), call.observer.snapshot());
        // The call is ours if the host kept the link we asked with.
        let mut owner = pending.take().filter(|p| call.audio.is_some() && !p.mic.is_closed());
        tx.send(text(Frame::CallStarted { audio: if owner.is_some() { call.audio } else { None } })).await?;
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
                r = client.calls.changed() => {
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
                note = notice(&mut client.notices) => tx.send(noted(note)).await?,
                Ok(()) = client.usage.changed() => {
                    let usage = client.usage.borrow_and_update().clone().unwrap_or_default();
                    tx.send(text(Frame::Usage { usage: &usage })).await?
                }
                Ok(()) = client.voice.changed() => {
                    let voice = client.voice.borrow_and_update().clone().unwrap_or_default();
                    tx.send(text(Frame::Voice { voice: &voice })).await?
                }
                Ok(()) = client.settings.changed(), if control => {
                    let settings = client.settings.borrow_and_update().clone().unwrap_or_default();
                    tx.send(text(Frame::Settings { settings: &settings })).await?
                }
                Some(pcm) = speaker(owner.as_mut()) => tx.send(Message::binary(pcm)).await?,
                msg = rx.next() => match msg {
                    Some(Ok(Message::Binary(pcm))) => if let Some(p) = &owner {
                        let _ = p.mic.send(pcm.to_vec());
                    },
                    Some(Ok(Message::Text(cmd))) => {
                        let reply = match client.host(&cmd, &mut pending) {
                            Some(reply) => reply,
                            None => command(&call.director, control, &cmd).await,
                        };
                        tx.send(reply).await?
                    }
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
        return text(Frame::Error { message: CONTROL_OFF.into() });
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
        Command::ClearCache => ("clear_cache", director.clear_cache().await.map_err(|e| e.to_string())),
    };
    match result {
        Ok(()) => text(Frame::Ack { op }),
        Err(message) => text(Frame::Error { message }),
    }
}
