//! # `vesper-observe` — the remote protocol: calls over HTTP + WebSocket
//!
//! `vesperd`'s door for other machines: the web app (`web/`), a notebook, a
//! log shipper, an external agent. **Observe** (always): watch live calls.
//! **Control** (opt-in): start / end calls on the *browser's* mic + speaker
//! (over the WebSocket, or over WebRTC with the `webrtc` feature), and steer
//! them through the session's [`Director`]. The host starts one [`Server`]
//! and [`Server::attach`]es each call; clients stay connected across calls.
//! There is no auth on this door: transcripts stream and control drives the
//! conversation, so bind beyond loopback only on a trusted network (or put
//! `vesper-portal` in front). Routes the host adds with
//! [`Server::bind_with`] (agents, telephony) bring their own auth.
//!
//! Server → client, one JSON object per text frame, tagged by `kind`:
//!
//! | `kind` | when | payload |
//! |---|---|---|
//! | `hello` | first, on connect | `control`: whether commands are accepted; `webrtc`: whether calls may use WebRTC |
//! | `idle` | on connect / after a call, while it follows no call | — |
//! | `calls` | on connect and whenever calls start or end | `calls`: `[{id, agent, own, watching}]`, every live call |
//! | `call_started` | it follows a call: its own (started by its `start_call`), or one it chose to `watch` | `id`, `agent`; `audio`: `{input_rate, output_rate}` when it is its own, else `null` |
//! | `webrtc_answer` | after a `start_call` that offered WebRTC | `sdp`: the answer |
//! | `snapshot` | on attach, then at most every 100 ms while it changes | `snapshot`: [`vesper::Snapshot`] |
//! | `event` | every session event (a late joiner first gets the call's lifecycle events so far) | `seq`, `t_ms`, `event`: `{type, data}` ([`vesper::SessionEvent`]) |
//! | `call_ended` | the call it followed ended (or it stopped following it) | — |
//! | `ack` / `error` | the answer to a command, or a host [`Server::notice`] | `op` / `message` |
//! | `reply` | the answer to a host op (see below) | `id`, `op`, `ok`, `data` or `error` |
//! | `topic` | on connect and whenever the host publishes it ([`Server::publish`]) | `topic`, `data` |
//! | `usage` | on connect and whenever the host publishes it ([`Server::usage`]) | `usage`: provider usage (tokens, cost, audio time) |
//! | `agent` | the tool-making agent's progress, tool and provider ops ([`Server::agent`]) | `agent` |
//!
//! Plain HTTP: `GET /healthz`; `GET /api/…` (the host's JSON, [`Server::serve_api`]);
//! `GET /audio/<call>/<id>.wav` (recorded audio, with ranges, [`Server::serve_audio`]);
//! `GET /voice/…` (the enrolled voice); pages the host registers
//! ([`Server::serve_page`]); anything else is told where the web app is.
//!
//! Client → server commands (only with `control` on), tagged by `op`:
//!
//! ```json
//! {"op": "start_call", "agent": "sales", "webrtc": {"sdp": "<offer>"}}
//! {"op": "end_call"}
//! {"op": "watch", "call": "<id>"}
//! {"op": "camera_frame", "jpeg_base64": "<a JPEG>"}
//! {"op": "interrupt"}
//! {"op": "insert_event",  "text": "The taxi has arrived."}
//! {"op": "insert_speech", "text": "Your order is confirmed."}
//! {"op": "insert_sound",  "pcm_base64": "<i16 LE mono>", "sample_rate": 16000}
//! {"op": "cache_answer",  "question": "When does the shop open?", "answer": "At nine."}
//! {"op": "clear_cache"}
//! {"op": "<any other op>", "id": "r1", ...}   → the host ([`Request::Op`]), answered by a `reply`
//! ```
//!
//! Any number of calls run at once; each client follows one: its own, else
//! the one it `watch`es. `end_call` ends the one it follows (or its own still
//! starting). `start_call` / `end_call` go to the host as a [`Request`] (see
//! [`Server::requests`]). **Audio**, only for the client whose `start_call`
//! started the call: over the WebSocket, the client sends its mic as binary
//! i16 LE mono PCM at `input_rate` and gets the reply back at `output_rate`;
//! on a `barge_in` event it drops what it has queued. With WebRTC, both
//! directions are Opus over the peer connection instead (the server drops its
//! queue on a barge-in). Closing the socket ends the call.

#[cfg(feature = "webrtc")]
pub mod webrtc;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, Request as HttpRequest, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{info, warn};
use vesper::audio::i16_bytes_to_f32;
use vesper::{Director, Observer, Snapshot, Stamped};

/// Answers `GET /api/…` (the path, query included) with JSON; `None`: 404.
/// Runs off the async threads.
pub type Api = Arc<dyn Fn(&str) -> Option<serde_json::Value> + Send + Sync>;

/// Fastest snapshot rate per client.
const SNAPSHOT_EVERY: Duration = Duration::from_millis(100);

/// How long a host op may take before the client is told it timed out.
const OP_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Frame<'a> {
    Hello { control: bool, webrtc: bool },
    Idle,
    Calls { calls: &'a [CallInfo] },
    CallStarted { audio: Option<Rates>, id: &'a str, agent: &'a str },
    WebrtcAnswer { sdp: &'a str },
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
    /// The tool-making agent's progress and reply.
    Agent { agent: &'a serde_json::Value },
    /// A value the host keeps current under a name.
    Topic { topic: &'a str, data: &'a serde_json::Value },
    /// The answer to a host op.
    Reply { id: &'a serde_json::Value, op: &'a str, ok: bool, #[serde(skip_serializing_if = "Option::is_none")] data: Option<&'a serde_json::Value>, #[serde(skip_serializing_if = "Option::is_none")] error: Option<&'a str> },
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
    /// A JPEG from the caller's camera, about one a second.
    CameraFrame { jpeg_base64: String },
}

/// A browser's WebRTC offer, sent with `start_call`.
#[derive(Debug, Clone, Deserialize)]
pub struct Offer {
    pub sdp: String,
}

/// What a client asks of the host, which owns the call lifecycle.
#[derive(Debug)]
pub enum Request {
    /// Start a call on this client's audio. Keep `audio` for the call's
    /// lifetime; dropping it tells the client the call is not its own.
    /// `agent`: the agent it is (none: the first); `flow`: a call flow
    /// instead of the agent's. `token`: the call it starts carries it
    /// ([`Server::attach`]), so the client knows its own. `transport`:
    /// `websocket` or `webrtc`.
    StartCall { audio: AudioLink, agent: Option<String>, flow: Option<String>, token: u64, transport: &'static str },
    /// End call `call`, or the one started with `token` (still starting too).
    EndCall { call: Option<String>, token: Option<u64> },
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
    CheckModel { id: String, provider: String, model: serde_json::Value, settings: serde_json::Value, preview: bool, text: String },
    /// A message to the tool-making agent: the conversation so far
    /// (`[{role, content}]`); [`Server::agent`] answers.
    AgentMessage { id: String, messages: serde_json::Value },
    /// A tool action from the Tools page (`test_tool`, `mcp_tools`…);
    /// [`Server::agent`] answers `{id, text, failed}`.
    ToolOp { id: String, action: String, args: serde_json::Value },
    /// A provider action from the Models page (`list_models`, `setup`);
    /// [`Server::agent`] answers, as often as it has news, `{id, …}`.
    ProviderOp { id: String, action: String, args: serde_json::Value },
    /// Any other op (`args`: the whole command); answer through `reply`.
    Op { op: String, args: serde_json::Value, reply: oneshot::Sender<Result<serde_json::Value, String>> },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum HostOp {
    StartCall {
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        flow: Option<String>,
        #[serde(default)]
        webrtc: Option<Offer>,
    },
    EndCall,
    /// Follow this call (none: stop following one), when not on its own.
    Watch {
        #[serde(default)]
        call: Option<String>,
    },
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
        /// A preview of this text (empty: the usual sample).
        #[serde(default)]
        text: String,
    },
    AgentMessage { id: String, messages: serde_json::Value },
    ToolOp { id: String, action: String, args: serde_json::Value },
    ProviderOp { id: String, action: String, args: serde_json::Value },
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
    /// The call's audio goes over this peer connection instead of the socket.
    #[cfg(feature = "webrtc")]
    rtc: Option<webrtc::Bridge>,
}

impl Pipe {
    fn over_webrtc(&self) -> bool {
        #[cfg(feature = "webrtc")]
        return self.rtc.is_some();
        #[cfg(not(feature = "webrtc"))]
        false
    }
}

/// Reply frames buffered toward the browser (~2 s of 40 ms frames).
const AUDIO_QUEUE: usize = 50;

/// A live call.
#[derive(Clone)]
struct Call {
    id: String,
    /// The agent's name.
    agent: String,
    token: u64,
    observer: Observer,
    director: Director,
    audio: Option<Rates>,
}

/// A live call as a client sees it in the list.
#[derive(Serialize, PartialEq, Clone)]
struct CallInfo {
    id: String,
    agent: String,
    own: bool,
    watching: bool,
}

/// Each `start_call`'s token.
static TOKENS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Everything a connection needs, shared by the router.
#[derive(Clone)]
struct Shared {
    /// Every live call, oldest first.
    call: watch::Sender<Vec<Call>>,
    notices: broadcast::Sender<Notice>,
    usage: watch::Sender<Option<serde_json::Value>>,
    voice: watch::Sender<Option<serde_json::Value>>,
    settings: watch::Sender<Option<serde_json::Value>>,
    /// Named values the host keeps current: `topic → (version, value)`.
    topics: watch::Sender<BTreeMap<String, (u64, serde_json::Value)>>,
    audio_dir: Arc<OnceLock<std::path::PathBuf>>,
    voice_dir: Arc<OnceLock<std::path::PathBuf>>,
    api: Arc<OnceLock<Api>>,
    pages: Arc<RwLock<HashMap<String, Arc<str>>>>,
    requests: mpsc::UnboundedSender<Request>,
    control: bool,
    #[cfg(feature = "webrtc")]
    webrtc: Arc<OnceLock<webrtc::Config>>,
}

/// A running endpoint. Dropping it stops accepting and closes every client.
pub struct Server {
    shared: Shared,
    requests: Option<mpsc::UnboundedReceiver<Request>>,
    addr: SocketAddr,
    accept: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Listen on `addr` (e.g. `127.0.0.1:7878`; port 0 picks one). With
    /// `control`, clients may also send commands.
    pub async fn bind(addr: &str, control: bool) -> anyhow::Result<Self> {
        Self::bind_with(addr, control, Router::new()).await
    }

    /// [`Self::bind`], with the host's own `routes` in front of the built-in
    /// ones (they win where paths overlap). Handlers can read the caller's
    /// address with `ConnectInfo<SocketAddr>`.
    pub async fn bind_with(addr: &str, control: bool, routes: Router) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        if !addr.ip().is_loopback() {
            warn!(target: "observe", %addr, control, "observability server is reachable from the network — it streams transcripts");
        }
        let (notices, _) = broadcast::channel(16);
        let (req_tx, requests) = mpsc::unbounded_channel();
        let shared = Shared {
            call: watch::Sender::new(Vec::new()),
            notices,
            usage: watch::Sender::new(None),
            voice: watch::Sender::new(None),
            settings: watch::Sender::new(None),
            topics: watch::Sender::new(BTreeMap::new()),
            audio_dir: Arc::default(),
            voice_dir: Arc::default(),
            api: Arc::default(),
            pages: Arc::default(),
            requests: req_tx,
            control,
            #[cfg(feature = "webrtc")]
            webrtc: Arc::default(),
        };
        let builtin = Router::new().route("/healthz", axum::routing::get(healthz)).fallback(fallback).with_state(shared.clone());
        let app = routes.merge(builtin).layer(axum::middleware::map_response(close_after));
        let accept = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await {
                warn!(target: "observe", "the server stopped: {e}");
            }
        });
        info!(target: "observe", %addr, control, "🔭 observability server listening");
        Ok(Self { shared, requests: Some(requests), addr, accept })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// A call is live: `id`, its agent's name, the token of the `start_call`
    /// that asked for it. `audio`: it runs on that client's browser audio.
    pub fn attach(&self, id: &str, agent: &str, token: u64, observer: Observer, director: Director, audio: Option<Rates>) {
        let call = Call { id: id.into(), agent: agent.into(), token, observer, director, audio };
        self.shared.call.send_modify(|calls| {
            calls.retain(|c| c.id != id);
            calls.push(call);
        });
    }

    /// Call `id` ended.
    pub fn detach(&self, id: &str) {
        self.shared.call.send_if_modified(|calls| {
            let n = calls.len();
            calls.retain(|c| c.id != id);
            calls.len() != n
        });
    }

    /// Clients' requests (only the first caller gets them).
    pub fn requests(&mut self) -> Option<mpsc::UnboundedReceiver<Request>> {
        self.requests.take()
    }

    /// Publish provider usage to every client (the latest value is also sent
    /// to clients that connect later).
    pub fn usage(&self, usage: serde_json::Value) {
        self.shared.usage.send_replace(Some(usage));
    }

    /// Publish the enrolled voice's status to every client (and to later ones).
    pub fn voice(&self, voice: serde_json::Value) {
        self.shared.voice.send_replace(Some(voice));
    }

    /// Publish the settings to every client that may change them (and to later ones).
    pub fn settings(&self, settings: serde_json::Value) {
        self.shared.settings.send_replace(Some(settings));
    }

    /// Keep `topic` at `data` for every client: sent now, to later clients
    /// on connect, and again whenever it changes.
    pub fn publish(&self, topic: &str, data: serde_json::Value) {
        self.shared.topics.send_modify(|t| {
            let version = t.get(topic).map_or(1, |(v, _)| v + 1);
            t.insert(topic.to_string(), (version, data));
        });
    }

    /// Serve `GET /voice/enroll.wav` (the enrolled voice's recording) from `dir`.
    pub fn serve_voice(&self, dir: std::path::PathBuf) {
        let _ = self.shared.voice_dir.set(dir);
    }

    /// Answer `GET /api/…` with `api`.
    pub fn serve_api(&self, api: Api) {
        let _ = self.shared.api.set(api);
    }

    /// Serve `GET /audio/<call>/<file>.wav` from `dir` (the trace store's audio).
    pub fn serve_audio(&self, dir: std::path::PathBuf) {
        let _ = self.shared.audio_dir.set(dir);
    }

    /// Serve `html` as a page at `path` (e.g. `/` for the web app).
    pub fn serve_page(&self, path: &str, html: Arc<str>) {
        self.shared.pages.write().unwrap_or_else(|p| p.into_inner()).insert(path.to_string(), html);
    }

    /// Let calls use WebRTC with these network settings.
    #[cfg(feature = "webrtc")]
    pub fn webrtc(&self, config: webrtc::Config) {
        let _ = self.shared.webrtc.set(config);
    }

    /// Tell every client something the host did not ack (e.g. why a
    /// requested call could not start); sent as an `error` frame.
    pub fn notice(&self, message: impl Into<String>) {
        let _ = self.shared.notices.send(Notice::Error(message.into()));
    }

    /// Tell the clients how the tool-making agent is getting on.
    pub fn agent(&self, agent: serde_json::Value) {
        let _ = self.shared.notices.send(Notice::Agent(agent));
    }

    /// Tell the clients what checking a model found.
    pub fn checked(&self, check: serde_json::Value) {
        let _ = self.shared.notices.send(Notice::Checked(check));
    }

    /// Whether any call is attached.
    pub fn has_call(&self) -> bool {
        !self.shared.call.borrow().is_empty()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// Plain HTTP answers close their connection, as this door always did: a
/// proxy in front (the portal) forwards one request per connection.
async fn close_after(mut res: Response) -> Response {
    if res.status() != StatusCode::SWITCHING_PROTOCOLS && !res.headers().contains_key(header::CONNECTION) {
        res.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    res
}

async fn healthz(State(s): State<Shared>) -> Response {
    let calls = s.call.borrow().len();
    json_response(StatusCode::OK, &serde_json::json!({ "status": "ok", "call": calls > 0, "calls": calls }))
}

fn json_response(status: StatusCode, body: &serde_json::Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json"), (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (header::CACHE_CONTROL, "no-store")], body.to_string()).into_response()
}

fn is_upgrade(req: &HttpRequest) -> bool {
    req.headers().get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

/// A WebSocket upgrade (on any path) goes to [`serve`]; `GET /api/…` gets the
/// host's JSON; `/audio/…` and `/voice/…` recorded WAVs; registered pages;
/// anything else is told where the web app is.
async fn fallback(State(s): State<Shared>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: HttpRequest) -> Response {
    if is_upgrade(&req) {
        let (mut parts, _) = req.into_parts();
        return match WebSocketUpgrade::from_request_parts(&mut parts, &s).await {
            Ok(ws) => ws.on_upgrade(move |socket| async move {
                if let Err(e) = serve(socket, Client::new(&s)).await {
                    info!(target: "observe", %peer, "client left: {e:#}");
                }
            }),
            Err(rejection) => rejection.into_response(),
        };
    }
    if req.method() == Method::OPTIONS {
        return (StatusCode::NO_CONTENT, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, OPTIONS"), (header::ACCESS_CONTROL_ALLOW_HEADERS, "authorization, content-type")]).into_response();
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "not here\n").into_response();
    }
    let path = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let route = req.uri().path().to_string();
    if let (true, Some(api)) = (route.starts_with("/api/"), s.api.get().cloned()) {
        return match tokio::task::spawn_blocking(move || api(&path)).await {
            Ok(Some(json)) => json_response(StatusCode::OK, &json),
            Ok(None) => json_response(StatusCode::NOT_FOUND, &serde_json::Value::Null),
            Err(e) => json_response(StatusCode::INTERNAL_SERVER_ERROR, &serde_json::json!({ "error": e.to_string() })),
        };
    }
    // The enrolled voice and its fillers change in place: never cached.
    if let Some(file) = voice_file(s.voice_dir.get(), &route).or_else(|| audio_file(s.audio_dir.get(), &route)) {
        use tower::ServiceExt;
        let mut res = match tower_http::services::ServeFile::new_with_mime(&file, &"audio/wav".parse().expect("a mime type")).oneshot(req).await {
            Ok(r) => r.map(Body::new),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        };
        res.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return res;
    }
    let page = s.pages.read().unwrap_or_else(|p| p.into_inner()).get(&route).cloned();
    if let Some(html) = page {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::X_FRAME_OPTIONS, "DENY"), (header::REFERRER_POLICY, "same-origin"), (header::CACHE_CONTROL, "no-store")],
            html.to_string(),
        )
            .into_response();
    }
    (
        StatusCode::UPGRADE_REQUIRED,
        [(header::UPGRADE, "websocket"), (header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "vesperd speaks WebSocket here: open the VESPER web app (web/index.html) and connect it to ws://<this host>:<port>\n",
    )
        .into_response()
}

/// One connection's view of the server.
struct Client {
    calls: watch::Receiver<Vec<Call>>,
    notices: broadcast::Receiver<Notice>,
    usage: watch::Receiver<Option<serde_json::Value>>,
    voice: watch::Receiver<Option<serde_json::Value>>,
    settings: watch::Receiver<Option<serde_json::Value>>,
    topics: watch::Receiver<BTreeMap<String, (u64, serde_json::Value)>>,
    /// The version of each topic this client was sent.
    sent: HashMap<String, u64>,
    requests: mpsc::UnboundedSender<Request>,
    control: bool,
    /// Answers to this client's host ops, as they come back.
    replies_tx: mpsc::UnboundedSender<Message>,
    replies: mpsc::UnboundedReceiver<Message>,
    #[cfg(feature = "webrtc")]
    webrtc: Option<webrtc::Config>,
}

impl Client {
    fn new(s: &Shared) -> Self {
        let (replies_tx, replies) = mpsc::unbounded_channel();
        Self {
            calls: s.call.subscribe(),
            notices: s.notices.subscribe(),
            usage: s.usage.subscribe(),
            voice: s.voice.subscribe(),
            settings: s.settings.subscribe(),
            topics: s.topics.subscribe(),
            sent: HashMap::new(),
            requests: s.requests.clone(),
            control: s.control,
            replies_tx,
            replies,
            #[cfg(feature = "webrtc")]
            webrtc: s.webrtc.get().cloned(),
        }
    }

    fn webrtc_on(&self) -> bool {
        #[cfg(feature = "webrtc")]
        return self.control && self.webrtc.is_some();
        #[cfg(not(feature = "webrtc"))]
        false
    }

    /// The topics that changed since this client was last sent them.
    fn changed_topics(&mut self) -> Vec<Message> {
        let topics = self.topics.borrow_and_update().clone();
        let mut out = Vec::new();
        for (name, (version, data)) in topics {
            if self.sent.get(&name) != Some(&version) {
                out.push(text(Frame::Topic { topic: &name, data: &data }));
                self.sent.insert(name, version);
            }
        }
        out
    }

    /// Answer a host command; `None` for a command the session's director
    /// runs (and for `watch`, the connection's own). A start leaves this
    /// client's ends of the audio link, with its token, in `pipe` (and, with
    /// WebRTC, the answer to send in `answer`). `following`: the call it
    /// follows now (what `end_call` ends).
    async fn host(&mut self, json: &str, pipe: &mut Option<(u64, Pipe)>, answer: &mut Option<String>, following: Option<&str>) -> Option<Message> {
        let value: serde_json::Value = match serde_json::from_str(json) {
            Ok(v) => v,
            Err(e) => return Some(text(Frame::Error { message: format!("bad command: {e}") })),
        };
        let op_name = value.get("op").and_then(|o| o.as_str()).unwrap_or_default().to_string();
        if is_director_op(&op_name) || op_name == "watch" {
            return None;
        }
        if !self.control {
            return Some(text(Frame::Error { message: CONTROL_OFF.into() }));
        }
        let op = match serde_json::from_value::<HostOp>(value.clone()) {
            Ok(op) => op,
            Err(_) if !KNOWN_HOST_OPS.contains(&op_name.as_str()) && !op_name.is_empty() => return Some(self.forward(op_name, value)),
            Err(e) => return Some(text(Frame::Error { message: format!("bad command: {e}") })),
        };
        let (op, req) = match op {
            HostOp::StartCall { agent, flow, webrtc } => {
                let (mic_tx, mic) = mpsc::unbounded_channel();
                let (speaker, speaker_rx) = mpsc::channel(AUDIO_QUEUE);
                #[cfg(feature = "webrtc")]
                let rtc = match (webrtc, &self.webrtc) {
                    (Some(offer), Some(cfg)) => match webrtc::Bridge::accept(cfg, &offer.sdp, mic_tx.clone()).await {
                        Ok((bridge, sdp)) => {
                            *answer = Some(sdp);
                            Some(bridge)
                        }
                        Err(e) => return Some(text(Frame::Error { message: format!("webrtc: {e:#}") })),
                    },
                    (Some(_), None) => return Some(text(Frame::Error { message: "webrtc: not enabled on this server".into() })),
                    (None, _) => None,
                };
                #[cfg(not(feature = "webrtc"))]
                if webrtc.is_some() {
                    let _ = answer;
                    return Some(text(Frame::Error { message: "webrtc: this vesperd was built without WebRTC".into() }));
                }
                let p = Pipe {
                    mic: mic_tx,
                    speaker: speaker_rx,
                    #[cfg(feature = "webrtc")]
                    rtc,
                };
                let transport = if p.over_webrtc() { "webrtc" } else { "websocket" };
                let token = TOKENS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                *pipe = Some((token, p));
                ("start_call", Request::StartCall { audio: AudioLink { mic, speaker }, agent, flow, token, transport })
            }
            // The call it follows, or its own still starting.
            HostOp::EndCall => ("end_call", Request::EndCall { call: following.map(str::to_string), token: pipe.as_ref().map(|(t, _)| *t) }),
            HostOp::Watch { .. } => return None,
            HostOp::Enroll { pcm } => match base64::engine::general_purpose::STANDARD.decode(pcm) {
                Ok(bytes) => ("enroll", Request::Enroll { pcm: i16_bytes_to_f32(&bytes) }),
                Err(e) => return Some(text(Frame::Error { message: format!("enroll: bad audio: {e}") })),
            },
            HostOp::ForgetVoice => ("forget_voice", Request::ForgetVoice),
            HostOp::AddFiller { text } => ("add_filler", Request::AddFiller { text }),
            HostOp::RemoveFiller { id } => ("remove_filler", Request::RemoveFiller { id }),
            HostOp::SaveSettings { settings } => ("save_settings", Request::SaveSettings { settings }),
            HostOp::CheckModel { id, provider, model, settings, preview, text } => ("check_model", Request::CheckModel { id, provider, model, settings, preview, text }),
            HostOp::AgentMessage { id, messages } => ("agent_message", Request::AgentMessage { id, messages }),
            HostOp::ToolOp { id, action, args } => ("tool_op", Request::ToolOp { id, action, args }),
            HostOp::ProviderOp { id, action, args } => ("provider_op", Request::ProviderOp { id, action, args }),
        };
        Some(match self.requests.send(req) {
            Ok(()) => text(Frame::Ack { op }),
            Err(_) => text(Frame::Error { message: "the host is not taking requests".into() }),
        })
    }

    /// Hand any other op to the host; its `reply` arrives later.
    fn forward(&self, op: String, args: serde_json::Value) -> Message {
        let (reply, answer) = oneshot::channel();
        let id = args.get("id").cloned().unwrap_or(serde_json::Value::Null);
        if self.requests.send(Request::Op { op: op.clone(), args, reply }).is_err() {
            return text(Frame::Reply { id: &id, op: &op, ok: false, data: None, error: Some("the host is not taking requests") });
        }
        let out = self.replies_tx.clone();
        tokio::spawn(async move {
            let frame = match tokio::time::timeout(OP_TIMEOUT, answer).await {
                Ok(Ok(Ok(data))) => text(Frame::Reply { id: &id, op: &op, ok: true, data: Some(&data), error: None }),
                Ok(Ok(Err(e))) => text(Frame::Reply { id: &id, op: &op, ok: false, data: None, error: Some(&e) }),
                Ok(Err(_)) => text(Frame::Reply { id: &id, op: &op, ok: false, data: None, error: Some("the host dropped the request") }),
                Err(_) => text(Frame::Reply { id: &id, op: &op, ok: false, data: None, error: Some("timed out") }),
            };
            let _ = out.send(frame);
        });
        text(Frame::Ack { op: "queued" })
    }
}

/// Ops the session's director runs (only during a call).
fn is_director_op(op: &str) -> bool {
    matches!(op, "interrupt" | "insert_event" | "insert_speech" | "insert_sound" | "cache_answer" | "clear_cache" | "camera_frame")
}

const KNOWN_HOST_OPS: &[&str] = &["start_call", "end_call", "watch", "enroll", "forget_voice", "add_filler", "remove_filler", "save_settings", "check_model", "agent_message", "tool_op", "provider_op"];

/// The reply's next PCM for the call's audio owner; pending otherwise (and
/// for a WebRTC call, whose reply goes over the peer connection).
async fn speaker(pipe: Option<&mut Pipe>) -> Option<Vec<u8>> {
    match pipe {
        Some(p) => p.speaker.recv().await,
        None => std::future::pending().await,
    }
}

/// Follows a call's WebRTC peer connection (nothing without the feature).
#[cfg(feature = "webrtc")]
type RtcWatch = watch::Receiver<webrtc::State>;
#[cfg(not(feature = "webrtc"))]
type RtcWatch = ();

fn rtc_watch(pipe: Option<&Pipe>) -> Option<RtcWatch> {
    #[cfg(feature = "webrtc")]
    return pipe.and_then(|p| p.rtc.as_ref()).map(|r| r.watch());
    #[cfg(not(feature = "webrtc"))]
    {
        let _ = pipe;
        None
    }
}

/// Resolves when the call's WebRTC peer connection is gone; pending for a
/// call over the WebSocket (or none).
async fn rtc_closed(w: Option<&mut RtcWatch>) {
    #[cfg(feature = "webrtc")]
    if let Some(w) = w {
        let _ = w.wait_for(|s| *s == webrtc::State::Closed).await;
        return;
    }
    let _ = w;
    std::future::pending().await
}

/// Sent to every client, whatever it is doing.
#[derive(Clone)]
enum Notice {
    Error(String),
    Checked(serde_json::Value),
    Agent(serde_json::Value),
}

fn noted(note: Notice) -> Message {
    match note {
        Notice::Error(message) => text(Frame::Error { message }),
        Notice::Checked(check) => text(Frame::Checked { check: &check }),
        Notice::Agent(agent) => text(Frame::Agent { agent: &agent }),
    }
}

const CONTROL_OFF: &str = "control is off ([remote] control = true enables it)";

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

/// The list of live calls as this client sees it.
fn call_list(calls: &[Call], own: Option<&str>, watching: Option<&str>) -> Vec<CallInfo> {
    calls.iter().map(|c| CallInfo { id: c.id.clone(), agent: c.agent.clone(), own: own == Some(c.id.as_str()), watching: watching == Some(c.id.as_str()) }).collect()
}

/// `{"op": "watch", "call": …}`: the call it names (`Some(None)`: none).
fn watch_op(json: &str) -> Option<Option<String>> {
    match serde_json::from_str::<HostOp>(json).ok()? {
        HostOp::Watch { call } => Some(call),
        _ => None,
    }
}

/// Whether this event means queued reply audio must go (a barge-in or a hold).
fn flushes(stamped: &Stamped) -> bool {
    matches!(stamped.event, vesper::SessionEvent::BargeIn | vesper::SessionEvent::PlaybackHeld)
}

async fn serve(socket: WebSocket, mut client: Client) -> anyhow::Result<()> {
    let (mut tx, mut rx) = socket.split();
    let control = client.control;
    tx.send(text(Frame::Hello { control, webrtc: client.webrtc_on() })).await?;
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
    for frame in client.changed_topics() {
        tx.send(frame).await?;
    }
    // Our ends of the link from our last `start_call` (with its token), until its call goes live.
    let mut pending: Option<(u64, Pipe)> = None;
    // A WebRTC answer waiting to be sent.
    let mut answer: Option<String> = None;
    // Our own call (its id and our ends of its audio), and the one we chose to watch.
    let (mut own, mut owner): (Option<String>, Option<Pipe>) = (None, None);
    let mut watching: Option<String> = None;
    let mut listed: Option<Vec<CallInfo>> = None;

    loop {
        let calls = client.calls.borrow_and_update().clone();
        // Our call went live, or ended.
        if let Some(c) = pending.as_ref().and_then(|(t, _)| calls.iter().find(|c| c.token == *t)) {
            own = Some(c.id.clone());
            owner = pending.take().map(|(_, p)| p).filter(|p| c.audio.is_some() && !p.mic.is_closed());
        }
        if own.as_ref().is_some_and(|id| !calls.iter().any(|c| &c.id == id)) {
            (own, owner) = (None, None);
        }
        if watching.as_ref().is_some_and(|id| !calls.iter().any(|c| &c.id == id)) {
            watching = None;
        }
        let list = call_list(&calls, own.as_deref(), watching.as_deref());
        if listed.as_ref() != Some(&list) {
            tx.send(text(Frame::Calls { calls: &list })).await?;
            listed = Some(list);
        }
        let followed = own.as_ref().or(watching.as_ref()).and_then(|id| calls.iter().find(|c| &c.id == id)).cloned();
        let Some(call) = followed else {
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
                    Ok(()) = client.topics.changed() => for frame in client.changed_topics() { tx.send(frame).await? },
                    Some(reply) = client.replies.recv() => tx.send(reply).await?,
                    msg = rx.next() => match msg {
                        Some(Ok(Message::Text(cmd))) => {
                            if let Some(call) = watch_op(cmd.as_str()) {
                                watching = call;
                                tx.send(text(Frame::Ack { op: "watch" })).await?;
                                break;
                            }
                            let reply = client.host(cmd.as_str(), &mut pending, &mut answer, None).await.unwrap_or_else(|| text(Frame::Error { message: "no call is running".into() }));
                            tx.send(reply).await?;
                            if let Some(sdp) = answer.take() {
                                tx.send(text(Frame::WebrtcAnswer { sdp: &sdp })).await?;
                            }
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
        let mine = own.as_deref() == Some(call.id.as_str());
        #[cfg(feature = "webrtc")]
        if let (true, Some(p), Some(rates)) = (mine, owner.as_mut(), call.audio) {
            if let Some(rtc) = &p.rtc {
                rtc.set_rates(rates.input_rate, rates.output_rate);
            }
        }
        let mut rtc = rtc_watch(owner.as_ref().filter(|_| mine));
        tx.send(text(Frame::CallStarted { audio: if mine && owner.is_some() { call.audio } else { None }, id: &call.id, agent: &call.agent })).await?;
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
                    if r.is_err() { return Ok(()) }
                    let calls = client.calls.borrow().clone();
                    // Ours started meanwhile, or this one ended: follow again.
                    let ours_live = pending.as_ref().is_some_and(|(t, _)| calls.iter().any(|c| c.token == *t));
                    if !calls.iter().any(|c| c.id == call.id) || (ours_live && !mine) {
                        tx.send(text(Frame::CallEnded)).await?;
                        break;
                    }
                    let list = call_list(&calls, own.as_deref(), watching.as_deref());
                    if listed.as_ref() != Some(&list) {
                        tx.send(text(Frame::Calls { calls: &list })).await?;
                        listed = Some(list);
                    }
                }
                ev = events.recv() => match ev {
                    Ok(stamped) if stamped.seq > seen => {
                        if flushes(&stamped) {
                            if let Some(p) = owner.as_mut().filter(|_| mine) {
                                if p.over_webrtc() {
                                    while p.speaker.try_recv().is_ok() {}
                                    #[cfg(feature = "webrtc")]
                                    if let Some(rtc) = &p.rtc { rtc.flush(); }
                                }
                            }
                        }
                        tx.send(text(Frame::Event(&stamped))).await?
                    }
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
                Ok(()) = client.topics.changed() => for frame in client.changed_topics() { tx.send(frame).await? },
                Some(reply) = client.replies.recv() => tx.send(reply).await?,
                () = rtc_closed(rtc.as_mut()) => {
                    // The peer is gone: closing our end of the mic ends the call.
                    rtc = None;
                    owner = None;
                    tx.send(text(Frame::Error { message: "webrtc: the audio connection closed".into() })).await?;
                }
                Some(pcm) = speaker(owner.as_mut().filter(|_| mine)) => {
                    #[cfg(feature = "webrtc")]
                    if let Some(rtc) = owner.as_ref().and_then(|p| p.rtc.as_ref()) {
                        rtc.play(pcm);
                        continue;
                    }
                    tx.send(Message::binary(pcm)).await?
                }
                msg = rx.next() => match msg {
                    Some(Ok(Message::Binary(pcm))) => if let Some(p) = owner.as_ref().filter(|p| mine && !p.over_webrtc()) {
                        let _ = p.mic.send(pcm.to_vec());
                    },
                    Some(Ok(Message::Text(cmd))) => {
                        if let Some(next) = watch_op(cmd.as_str()) {
                            tx.send(text(Frame::Ack { op: "watch" })).await?;
                            // Its own call stays followed; watching another starts after it.
                            if !mine && next.as_deref() != Some(call.id.as_str()) {
                                watching = next;
                                tx.send(text(Frame::CallEnded)).await?;
                                break;
                            }
                            watching = next;
                            continue;
                        }
                        let reply = match client.host(cmd.as_str(), &mut pending, &mut answer, Some(&call.id)).await {
                            Some(reply) => reply,
                            None => command(&call.director, control, cmd.as_str()).await,
                        };
                        // A quiet command (a camera frame) answers nothing.
                        if !matches!(&reply, Message::Text(t) if t.is_empty()) {
                            tx.send(reply).await?;
                        }
                        if let Some(sdp) = answer.take() {
                            tx.send(text(Frame::WebrtcAnswer { sdp: &sdp })).await?;
                        }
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
        // Quiet: no ack for each picture.
        Command::CameraFrame { jpeg_base64 } => {
            return match base64::engine::general_purpose::STANDARD.decode(jpeg_base64.as_bytes()) {
                Ok(jpeg) => {
                    director.camera_frame(jpeg);
                    Message::text(String::new())
                }
                Err(e) => text(Frame::Error { message: format!("camera frame: {e}") }),
            };
        }
    };
    match result {
        Ok(()) => text(Frame::Ack { op }),
        Err(message) => text(Frame::Error { message }),
    }
}
