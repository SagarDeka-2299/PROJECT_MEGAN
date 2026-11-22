//! What the daemon's integration tests share: a vesperd in miniature (the
//! backbone, the agents' hub, the phone and their routes on a loopback port),
//! a stand-in for Twilio's REST API, and helpers that speak MCP, A2A and
//! Twilio's webhooks to it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::extract::Form;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{json, Value};
use vesper_link::AppConfig;

use crate::agents::Hub;
use crate::backbone::{Backbone, Learn};
use crate::phone::Phone;
use crate::tokens::Tokens;

/// Where the tests' Twilio account says this vesperd is reached.
pub const PUBLIC_URL: &str = "https://vesper.test";
pub const AUTH_TOKEN: &str = "secret";
pub const ACCOUNT_SID: &str = "AC0123456789abcdef0123456789abcdef";
pub const FROM_NUMBER: &str = "+15550001111";

/// A folder of its own, removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("vesperd-test-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).expect("a test folder");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// vesperd keeps its call history beside `$VESPER_SOCKET`. Point that at a
/// test folder once, before any backbone opens the history (the variable is
/// process-wide, so every test shares the folder: none may assume it empty).
pub fn isolate_data() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("vesperd-tests-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a test data folder");
        std::env::set_var("VESPER_SOCKET", dir.join("vesperd.sock"));
        dir
    })
}

/// `cfg` with Twilio set up, its REST calls going to `api_base`.
pub fn with_twilio(mut cfg: AppConfig, api_base: &str) -> AppConfig {
    let t = &mut cfg.telephony;
    t.provider = "twilio".into();
    t.public_url = PUBLIC_URL.into();
    t.twilio.account_sid = ACCOUNT_SID.into();
    t.twilio.auth_token = AUTH_TOKEN.into();
    t.twilio.from_number = FROM_NUMBER.into();
    t.twilio.api_base = api_base.into();
    cfg
}

/// The signature Twilio puts on a webhook to `path` (with its query) carrying `form`.
pub fn sign(path: &str, form: &[(&str, &str)]) -> String {
    vesper_telephony::twilio::signature(AUTH_TOKEN, &format!("{PUBLIC_URL}{path}"), &pairs(form))
}

pub fn pairs(form: &[(&str, &str)]) -> Vec<(String, String)> {
    form.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// Every event (`data:` line) of a server-sent event stream, as JSON.
pub fn sse_events(body: &str) -> Vec<Value> {
    body.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| serde_json::from_str(d.trim()).expect("each event is JSON")).collect()
}

/// Poll `f` until it holds (at most `within`).
pub async fn eventually(within: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if f() {
            return true;
        }
        if tokio::time::Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A vesperd with its agent and phone doors on a loopback port.
pub struct Rig {
    pub backbone: Backbone,
    pub hub: Arc<Hub>,
    pub phone: Arc<Phone>,
    pub tokens: Arc<Tokens>,
    pub learn: Learn,
    pub addr: SocketAddr,
    pub http: reqwest::Client,
    pub config_path: PathBuf,
    _server: vesper_observe::Server,
    /// Last, so it goes after everything that has files in it.
    pub dir: TempDir,
}

impl Rig {
    /// Save `cfg` and start a backbone on it, with the agents' and the
    /// phone's routes served on `127.0.0.1:<any port>`.
    pub async fn start(cfg: AppConfig) -> Self {
        isolate_data();
        let dir = TempDir::new("rig");
        let config_path = dir.path().join("config.toml");
        cfg.save(&config_path).expect("the test config saves");
        let learn = crate::learn::open(dir.path()).expect("the insight store opens");
        let backbone = Backbone::spawn(config_path.clone(), None, None, Some(learn.clone()));
        let hello = backbone.hello().await.expect("the backbone answers");
        assert!(hello.config_error.is_none(), "the test config loads: {:?}", hello.config_error);
        let tokens = Arc::new(Tokens::open(&dir.path().join("agent-tokens.json")).expect("tokens open"));
        let phone = Phone::new(backbone.clone());
        let hub = Arc::new(Hub { backbone: backbone.clone(), learn: Some(learn.clone()), tokens: tokens.clone(), phone: phone.clone() });
        let server = vesper_observe::Server::bind_with("127.0.0.1:0", false, Self::routes(&hub, &phone, dir.path())).await.expect("the door opens");
        let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(30)).build().expect("an HTTP client");
        Self { addr: server.local_addr(), backbone, hub, phone, tokens, learn, http, config_path, _server: server, dir }
    }

    /// The routes `remote::open` serves for agents and the phone.
    pub fn routes(hub: &Arc<Hub>, phone: &Arc<Phone>, data: &Path) -> axum::Router {
        crate::agents::mcp::routes(hub.clone()).merge(crate::agents::a2a::routes(hub.clone(), data).expect("a2a opens")).merge(phone.routes())
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// A token with these scopes; its secret.
    pub fn token(&self, scopes: &[&str]) -> String {
        let scopes: Vec<String> = scopes.iter().map(|s| s.to_string()).collect();
        self.tokens.create("test-agent", &scopes).expect("a token").1
    }

    /// POST `body` as JSON to `path`: the status, headers and body text.
    pub async fn post(&self, path: &str, body: &Value, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
        let mut req = self.http.post(self.url(path)).header("content-type", "application/json").header("accept", "application/json, text/event-stream").body(body.to_string());
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = req.send().await.expect("the request is answered");
        let (status, headers) = (res.status(), res.headers().clone());
        (status, headers, res.text().await.expect("a body"))
    }

    /// A JSON-RPC request to `/mcp` (as this machine, no token): the whole reply.
    pub async fn mcp(&self, method: &str, params: Value) -> Value {
        self.mcp_as(&[], method, params).await
    }

    pub async fn mcp_as(&self, headers: &[(&str, &str)], method: &str, params: Value) -> Value {
        let (status, _, body) = self.post("/mcp", &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }), headers).await;
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        serde_json::from_str(&body).expect("a JSON-RPC reply")
    }

    /// An MCP tool's result (`content`, `isError`, maybe `structuredContent`).
    pub async fn tool(&self, name: &str, args: Value) -> Value {
        self.tool_as(&[], name, args).await
    }

    pub async fn tool_as(&self, headers: &[(&str, &str)], name: &str, args: Value) -> Value {
        let reply = self.mcp_as(headers, "tools/call", json!({ "name": name, "arguments": args })).await;
        assert!(reply.get("error").is_none(), "{name} is a known tool: {reply}");
        reply["result"].clone()
    }

    /// A JSON-RPC request to `/a2a` (as this machine, no token): the whole reply.
    pub async fn a2a(&self, method: &str, params: Value) -> Value {
        self.a2a_as(&[], method, params).await
    }

    pub async fn a2a_as(&self, headers: &[(&str, &str)], method: &str, params: Value) -> Value {
        let (status, _, body) = self.post("/a2a", &json!({ "jsonrpc": "2.0", "id": "req-1", "method": method, "params": params }), headers).await;
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        serde_json::from_str(&body).expect("a JSON-RPC reply")
    }

    /// A streaming A2A request: the response's content type and its events.
    pub async fn a2a_stream(&self, method: &str, params: Value) -> (String, Vec<Value>) {
        let (status, headers, body) = self.post("/a2a", &json!({ "jsonrpc": "2.0", "id": "stream-1", "method": method, "params": params }), &[]).await;
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        let kind = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        (kind, sse_events(&body))
    }

    /// Poll `tasks/get` until task `id` is over (at most 15 s): the task.
    pub async fn finished_task(&self, id: &str) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let task = self.a2a("tasks/get", json!({ "id": id })).await["result"].clone();
            if matches!(task["status"]["state"].as_str(), Some("completed" | "failed" | "canceled" | "rejected")) {
                return task;
            }
            assert!(tokio::time::Instant::now() < deadline, "the task never finished: {task}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Poll `tasks/get` until `f` holds for task `id` (at most 15 s): the task.
    pub async fn task_until(&self, id: &str, f: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let task = self.a2a("tasks/get", json!({ "id": id })).await["result"].clone();
            if f(&task) {
                return task;
            }
            assert!(tokio::time::Instant::now() < deadline, "the task never got there: {task}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// POST a Twilio webhook (`path` with any query) carrying `form`: the status and body.
    pub async fn webhook(&self, path: &str, form: &[(&str, &str)], signature: Option<&str>) -> (StatusCode, String) {
        let mut req = self.http.post(self.url(path)).form(&pairs(form));
        if let Some(s) = signature {
            req = req.header("x-twilio-signature", s);
        }
        let res = req.send().await.expect("the webhook is answered");
        let status = res.status();
        (status, res.text().await.expect("a body"))
    }

    /// The webhook as Twilio sends it: signed.
    pub async fn signed_webhook(&self, path: &str, form: &[(&str, &str)]) -> (StatusCode, String) {
        self.webhook(path, form, Some(&sign(path, form))).await
    }
}

/// One request Twilio's stand-in received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    pub authorization: Option<String>,
    pub form: Vec<(String, String)>,
}

impl Seen {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.form.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn all(&self, name: &str) -> Vec<&str> {
        self.form.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect()
    }

    pub fn is_dial(&self) -> bool {
        self.path.ends_with("/Calls.json")
    }
}

#[derive(Default)]
struct Script {
    seen: Vec<Seen>,
    /// How a dial is answered (status, JSON body), and after how long.
    dial: (u16, Value),
    delay: Duration,
}

/// A stand-in for Twilio's REST API on a loopback port: each dial gets the
/// scripted answer, a hang-up is accepted, and every request is kept.
pub struct TwilioDouble {
    pub api_base: String,
    script: Arc<Mutex<Script>>,
    task: tokio::task::JoinHandle<()>,
}

impl TwilioDouble {
    /// Every dial is placed, as call `sid`.
    pub async fn placing(sid: &str) -> Self {
        Self::start(201, json!({ "sid": sid, "status": "queued" })).await
    }

    /// Every dial is refused with Twilio's own error.
    pub async fn refusing(status: u16, code: i64, message: &str) -> Self {
        Self::start(status, json!({ "code": code, "message": message, "more_info": format!("https://www.twilio.com/docs/errors/{code}"), "status": status })).await
    }

    async fn start(status: u16, body: Value) -> Self {
        let script = Arc::new(Mutex::new(Script { dial: (status, body), ..Script::default() }));
        let s = script.clone();
        let app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>| {
            let s = s.clone();
            async move {
                let seen = Seen { path: uri.path().to_string(), authorization: headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string), form };
                let dial = seen.is_dial();
                let (delay, (status, body)) = {
                    let mut s = s.lock().unwrap();
                    s.seen.push(seen);
                    if dial {
                        (s.delay, s.dial.clone())
                    } else {
                        (Duration::ZERO, (200, json!({ "status": "completed" })))
                    }
                };
                tokio::time::sleep(delay).await;
                (StatusCode::from_u16(status).expect("a status"), axum::Json(body)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port for the Twilio double");
        let api_base = format!("http://{}", listener.local_addr().expect("its address"));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { api_base, script, task }
    }

    /// Answer dials only after `delay`.
    pub fn slow_down(&self, delay: Duration) {
        self.script.lock().unwrap().delay = delay;
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.script.lock().unwrap().seen.clone()
    }

    pub fn dials(&self) -> Vec<Seen> {
        self.seen().into_iter().filter(Seen::is_dial).collect()
    }

    /// The calls hung up (`Status=completed` posted to the call), by id.
    pub fn hangups(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|s| !s.is_dial() && s.get("Status") == Some("completed"))
            .filter_map(|s| s.path.rsplit('/').next().and_then(|f| f.strip_suffix(".json")).map(str::to_string))
            .collect()
    }
}

impl Drop for TwilioDouble {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A URL nothing listens on.
pub async fn closed_port() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let addr = listener.local_addr().expect("its address");
    drop(listener);
    format!("http://{addr}")
}
