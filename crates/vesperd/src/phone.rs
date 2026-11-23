//! Phone calls through the configured telephony provider (`[telephony]`).
//!
//! - **Outbound** ([`Phone::dial`]): the provider rings the number; once
//!   answered, the call's audio connects to `/telephony/<provider>/media`
//!   with a one-time token, and a call starts on it (`Origin::Phone`).
//! - **Inbound** (`POST /telephony/twilio/voice`): the webhook is verified,
//!   the caller checked against `[telephony]`, and the call connected the
//!   same way — or refused (busy, not allowed).
//! - **Status** (`POST /telephony/twilio/status`): ringing, answered, busy,
//!   no answer… — followed by whoever dialled (an A2A task, the web app).
//!
//! The media stream is bridged to the call's PCM channels with
//! `vesper_telephony::PhoneCodec`; a barge-in clears what the provider has
//! buffered, so VESPER stops at once on the phone too.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};
use vesper_link::local::Origin;
use vesper_telephony::twilio::{self, Inbound, Twilio};
use vesper_telephony::{OutboundCall, PhoneCodec, StreamTarget, Telephony};

use crate::backbone::{Backbone, CallOptions, Cmd};
use crate::session_runtime::AudioSource;

/// A phone line's playback buffer plus the network (heard-prefix accuracy).
const PHONE_LATENCY_MS: u32 = 300;
/// A token not used within this long is dropped.
const PENDING_FOR: Duration = Duration::from_secs(600);
/// How long to let an outbound call ring.
const RING_SECS: u32 = 30;

/// Where a phone call stands, as the provider reports it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PhoneStatus {
    /// `dialing`, `ringing`, `in-progress`, `completed`, `busy`, `no-answer`, `failed`, `canceled`.
    pub state: String,
    pub provider_call_id: Option<String>,
    pub detail: Option<String>,
}

impl PhoneStatus {
    /// It ended without (or after) a conversation.
    pub fn is_over(&self) -> bool {
        matches!(self.state.as_str(), "completed" | "busy" | "no-answer" | "failed" | "canceled")
    }
}

struct Pending {
    options: CallOptions,
    created: Instant,
    status: watch::Sender<PhoneStatus>,
}

/// What a dial asks for, beyond the number.
#[derive(Debug, Clone, Default)]
pub struct DialRequest {
    pub to: String,
    pub instructions: Option<String>,
    pub greeting: Option<String>,
    pub flow: Option<String>,
    pub requested_by: Option<String>,
    /// The agent that holds the call, by id (none: the first).
    pub agent: Option<String>,
}

/// A placed call: follow it with [`Phone::status`] by `token`.
#[derive(Debug, Clone, Serialize)]
pub struct Dialed {
    pub token: String,
    pub provider_call_id: String,
    pub to: String,
}

pub struct Phone {
    backbone: Backbone,
    /// Calls that may connect their audio, by token.
    pending: Mutex<HashMap<String, Pending>>,
    /// Provider call id → token, to route status callbacks.
    by_call: Mutex<HashMap<String, String>>,
    /// The provider id of the phone call in progress (to hang it up).
    live_call: Mutex<Option<String>>,
}

impl Phone {
    pub fn new(backbone: Backbone) -> Arc<Self> {
        Arc::new(Self { backbone, pending: Mutex::default(), by_call: Mutex::default(), live_call: Mutex::default() })
    }

    fn config(&self) -> Arc<vesper_link::AppConfig> {
        self.backbone.config.borrow().clone()
    }

    /// The provider `[telephony]` names, or why there is none.
    fn provider(&self) -> Result<Arc<dyn Telephony>, String> {
        let cfg = self.config();
        let t = &cfg.telephony;
        t.ready()?;
        match t.provider.as_str() {
            "twilio" => Twilio::new(&t.twilio.account_sid, &t.twilio.auth_token, &t.twilio.from_number, &t.twilio.api_base).map(|p| Arc::new(p) as Arc<dyn Telephony>).map_err(|e| e.to_string()),
            other => Err(format!("unknown telephony provider `{other}`")),
        }
    }

    /// Whether phone calls can be made now, and the URLs to give the provider.
    pub fn readiness(&self) -> serde_json::Value {
        let cfg = self.config();
        let t = &cfg.telephony;
        let base = t.public_url.trim_end_matches('/');
        serde_json::json!({
            "provider": t.provider,
            "ready": t.ready().is_ok(),
            "why_not": t.ready().err(),
            "inbound": t.inbound,
            "from": t.twilio.from_number,
            "voice_url": (!base.is_empty()).then(|| format!("{base}/telephony/{}/voice", if t.provider.is_empty() { "twilio" } else { &t.provider })),
            "status_url": (!base.is_empty()).then(|| format!("{base}/telephony/{}/status", if t.provider.is_empty() { "twilio" } else { &t.provider })),
        })
    }

    fn urls(&self) -> (String, String) {
        let cfg = self.config();
        let base = cfg.telephony.public_url.trim_end_matches('/').to_string();
        let ws = base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
        (format!("{ws}/telephony/twilio/media"), format!("{base}/telephony/twilio/status"))
    }

    fn sweep(&self) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.retain(|_, v| v.created.elapsed() < PENDING_FOR);
    }

    /// Whether a phone call is live (the line carries one at a time).
    fn on_the_line(&self) -> bool {
        self.backbone.live.borrow().iter().any(|l| l.channel == "phone")
    }

    /// Ring `req.to`; the call starts when they answer.
    pub async fn dial(&self, req: DialRequest) -> Result<Dialed, String> {
        let provider = self.provider()?;
        let to = req.to.trim().to_string();
        if !vesper_link::sections::is_e164(&to) {
            return Err(format!("`{to}` is not a phone number like +14155550123"));
        }
        if self.on_the_line() {
            return Err("A phone call is already running: end it first".into());
        }
        self.sweep();
        let cfg = self.config();
        let token = vesper_telephony::stream_token();
        let (stream_url, status_url) = self.urls();
        let options = CallOptions {
            agent: req.agent.filter(|a| !a.trim().is_empty()),
            flow: req.flow.filter(|f| !f.trim().is_empty()),
            channel: "phone".into(),
            direction: "outbound".into(),
            peer: Some(to.clone()),
            instructions: req.instructions.filter(|i| !i.trim().is_empty()),
            greeting: req.greeting.filter(|g| !g.trim().is_empty()).or_else(|| Some(cfg.telephony.greeting.clone()).filter(|g| !g.trim().is_empty())),
            requested_by: req.requested_by,
            max_duration: (cfg.telephony.max_minutes > 0).then(|| Duration::from_secs(u64::from(cfg.telephony.max_minutes) * 60)),
            tag: Some(token.clone()),
            ..Default::default()
        };
        let (status, _) = watch::channel(PhoneStatus { state: "dialing".into(), provider_call_id: None, detail: None });
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(token.clone(), Pending { options, created: Instant::now(), status: status.clone() });
        let call = OutboundCall { to: to.clone(), stream: StreamTarget { url: stream_url, token: token.clone(), params: vec![("to".into(), to.clone())] }, status_url: Some(status_url), ring_secs: RING_SECS };
        match provider.dial(&call).await {
            Ok(placed) => {
                self.by_call.lock().unwrap_or_else(|e| e.into_inner()).insert(placed.provider_call_id.clone(), token.clone());
                status.send_modify(|s| {
                    s.provider_call_id = Some(placed.provider_call_id.clone());
                    s.state = if placed.status == "queued" { "dialing".into() } else { placed.status.clone() };
                });
                info!(target: "vesperd", to = %to, sid = %placed.provider_call_id, "📞 dialling");
                Ok(Dialed { token, provider_call_id: placed.provider_call_id, to })
            }
            Err(e) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&token);
                Err(format!("{e:#}"))
            }
        }
    }

    /// Follow a dialled call (by its token).
    pub fn status(&self, token: &str) -> Option<watch::Receiver<PhoneStatus>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).get(token).map(|p| p.status.subscribe())
    }

    /// Hang up a dialled call that has not connected yet, or the phone call in progress.
    pub async fn hang_up(&self, token: Option<&str>) -> Result<(), String> {
        let sid = match token {
            Some(t) => self.pending.lock().unwrap_or_else(|e| e.into_inner()).get(t).and_then(|p| p.status.borrow().provider_call_id.clone()),
            None => self.live_call.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        };
        match sid {
            Some(sid) => self.provider()?.hangup(&sid).await.map_err(|e| format!("{e:#}")),
            None => Err("no such phone call".into()),
        }
    }

    pub fn routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/telephony/twilio/voice", post(voice))
            .route("/telephony/twilio/status", post(status))
            .route("/telephony/twilio/media", get(media))
            .with_state(self.clone())
    }

    /// Verify a Twilio webhook to `path` (the URL Twilio was given: `public_url` + path).
    fn verified(&self, path: &str, query: Option<&str>, headers: &HeaderMap, form: &[(String, String)]) -> bool {
        let Ok(provider) = self.provider() else { return false };
        let base = self.config().telephony.public_url.trim_end_matches('/').to_string();
        let url = match query.filter(|q| !q.is_empty()) {
            Some(q) => format!("{base}{path}?{q}"),
            None => format!("{base}{path}"),
        };
        provider.verify(&url, form, headers.get("x-twilio-signature").and_then(|v| v.to_str().ok()))
    }
}

fn xml(reply: vesper_telephony::Reply) -> Response {
    ([(axum::http::header::CONTENT_TYPE, reply.content_type)], reply.body).into_response()
}

fn field<'a>(form: &'a [(String, String)], name: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// An incoming call: answer it on a media stream, or refuse it.
async fn voice(State(phone): State<Arc<Phone>>, uri: axum::http::Uri, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    if !phone.verified("/telephony/twilio/voice", uri.query(), &headers, &form) {
        warn!(target: "vesperd", "a phone webhook without a valid Twilio signature was refused");
        return (StatusCode::FORBIDDEN, "bad signature").into_response();
    }
    let Ok(provider) = phone.provider() else { return (StatusCode::SERVICE_UNAVAILABLE, "phone calls are off").into_response() };
    let cfg = phone.config();
    let t = &cfg.telephony;
    let from = field(&form, "From").unwrap_or_default().to_string();
    if t.inbound == "reject" {
        return xml(provider.reject(false));
    }
    if !t.allow_from.is_empty() && !t.allow_from.contains(&from) {
        info!(target: "vesperd", %from, "📵 a call from a number not allowed was refused");
        return xml(provider.reject(false));
    }
    if phone.on_the_line() {
        return xml(provider.reject(true));
    }
    phone.sweep();
    let token = vesper_telephony::stream_token();
    let (stream_url, _) = phone.urls();
    let sid = field(&form, "CallSid").unwrap_or_default().to_string();
    let options = CallOptions {
        flow: Some(t.inbound_flow.clone()).filter(|f| !f.trim().is_empty()),
        channel: "phone".into(),
        direction: "inbound".into(),
        peer: Some(from.clone()).filter(|f| !f.is_empty()),
        greeting: Some(t.greeting.clone()).filter(|g| !g.trim().is_empty()),
        max_duration: (t.max_minutes > 0).then(|| Duration::from_secs(u64::from(t.max_minutes) * 60)),
        tag: Some(token.clone()),
        ..Default::default()
    };
    let (status, _) = watch::channel(PhoneStatus { state: "ringing".into(), provider_call_id: Some(sid.clone()), detail: None });
    phone.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(token.clone(), Pending { options, created: Instant::now(), status });
    if !sid.is_empty() {
        phone.by_call.lock().unwrap_or_else(|e| e.into_inner()).insert(sid, token.clone());
    }
    info!(target: "vesperd", %from, "☎️ answering a call");
    xml(provider.connect(&StreamTarget { url: stream_url, token, params: vec![("from".into(), from)] }))
}

/// The provider reports how a call is going.
async fn status(State(phone): State<Arc<Phone>>, uri: axum::http::Uri, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    if !phone.verified("/telephony/twilio/status", uri.query(), &headers, &form) {
        return (StatusCode::FORBIDDEN, "bad signature").into_response();
    }
    let sid = field(&form, "CallSid").unwrap_or_default().to_string();
    let state = field(&form, "CallStatus").unwrap_or_default().to_string();
    let token = phone.by_call.lock().unwrap_or_else(|e| e.into_inner()).get(&sid).cloned();
    if let Some(token) = token {
        if let Some(p) = phone.pending.lock().unwrap_or_else(|e| e.into_inner()).get(&token) {
            p.status.send_modify(|s| {
                s.state = state.clone();
                s.detail = field(&form, "SipResponseCode").map(|c| format!("SIP {c}"));
            });
        }
        if matches!(state.as_str(), "completed" | "busy" | "no-answer" | "failed" | "canceled") {
            phone.by_call.lock().unwrap_or_else(|e| e.into_inner()).remove(&sid);
        }
    }
    info!(target: "vesperd", %sid, %state, "📞 call status");
    StatusCode::NO_CONTENT.into_response()
}

/// The call's audio: Twilio's media stream.
async fn media(State(phone): State<Arc<Phone>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    // The handshake is signed too; the token in the stream's start decides either way.
    if headers.contains_key("x-twilio-signature") {
        let (stream_url, _) = phone.urls();
        let ok = phone.provider().is_ok_and(|p| p.verify(&stream_url, &[], headers.get("x-twilio-signature").and_then(|v| v.to_str().ok())));
        if !ok {
            warn!(target: "vesperd", %peer, "a media stream with a bad signature was refused");
            return (StatusCode::FORBIDDEN, "bad signature").into_response();
        }
    }
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = bridge(phone, socket).await {
            info!(target: "vesperd", "phone stream ended: {e:#}");
        }
    })
}

/// Bridge one media stream to a call.
async fn bridge(phone: Arc<Phone>, socket: WebSocket) -> anyhow::Result<()> {
    let (mut tx, mut rx) = socket.split();
    // Wait for the stream's start (and its token).
    let (stream_sid, token, sid) = loop {
        let Some(msg) = tokio::time::timeout(Duration::from_secs(10), rx.next()).await? else { return Ok(()) };
        if let Message::Text(t) = msg? {
            match twilio::parse(t.as_str())? {
                Inbound::Start { stream_sid, call_sid, params } => break (stream_sid, params.get("token").cloned().unwrap_or_default(), call_sid),
                Inbound::Stop => return Ok(()),
                _ => continue,
            }
        }
    };
    let pending = phone.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&token);
    let Some(pending) = pending else {
        warn!(target: "vesperd", "a media stream with an unknown token was refused");
        return Ok(());
    };
    pending.status.send_modify(|s| {
        s.state = "in-progress".into();
        s.provider_call_id.get_or_insert(sid.clone());
    });
    *phone.live_call.lock().unwrap_or_else(|e| e.into_inner()) = Some(sid.clone());
    let cfg = phone.config();
    let mut codec = PhoneCodec::new(cfg.blueprint.input_sample_rate_hz, cfg.blueprint.output_sample_rate_hz);
    let (mic_tx, mic) = mpsc::unbounded_channel();
    let (speaker, mut speaker_rx) = mpsc::channel::<Vec<u8>>(50);
    let tag = pending.options.tag.clone();
    phone.backbone.send(Cmd::StartCall(Origin::Phone, AudioSource::Stream { mic, speaker, latency_ms: PHONE_LATENCY_MS }, pending.options));
    let mut live = phone.backbone.live.clone();
    // A start that fails closes the line at once instead of after the timeout.
    let mut updates = phone.backbone.updates.subscribe();
    // Our call's events (once it is live), for barge-ins.
    let mut events: Option<tokio::sync::broadcast::Receiver<vesper::Stamped>> = None;
    let mut director: Option<vesper::Director> = None;
    let mut seen_live = false;
    let started = Instant::now();
    let result = loop {
        tokio::select! {
            msg = rx.next() => match msg {
                Some(Ok(Message::Text(t))) => match twilio::parse(t.as_str()) {
                    Ok(Inbound::Media { payload }) => { let _ = mic_tx.send(codec.from_caller(&payload)); }
                    Ok(Inbound::Dtmf { digit }) => if let Some(d) = &director {
                        let _ = d.insert_event(format!("The caller pressed the {digit} key on their phone.")).await;
                    },
                    Ok(Inbound::Stop) => break Ok(()),
                    Ok(_) => {}
                    Err(e) => warn!(target: "vesperd", "an unreadable media message: {e:#}"),
                },
                Some(Ok(Message::Close(_))) | None => break Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => break Err(e.into()),
            },
            Some(pcm) = speaker_rx.recv() => {
                let mulaw = codec.to_caller(&pcm);
                if !mulaw.is_empty() {
                    tx.send(Message::text(twilio::media(&stream_sid, &mulaw))).await?;
                }
            }
            r = live.changed() => {
                if r.is_err() { break Ok(()) }
                let ours = live.borrow_and_update().iter().find(|l| l.tag == tag).cloned();
                match ours {
                    Some(l) => if !seen_live {
                        seen_live = true;
                        events = Some(l.observer.events());
                        director = Some(l.director.clone());
                    },
                    // Our call ended: close the stream.
                    None if seen_live => break Ok(()),
                    None => {}
                }
            }
            ev = next_event(events.as_mut()) => if matches!(ev.event, vesper::SessionEvent::BargeIn | vesper::SessionEvent::PlaybackHeld) {
                tx.send(Message::text(twilio::clear(&stream_sid))).await?;
            },
            u = updates.recv(), if !seen_live => if let Ok(crate::backbone::Update::Failed(why)) = u {
                break Err(anyhow::anyhow!("the call did not start: {why}"));
            },
            () = tokio::time::sleep(Duration::from_secs(1)), if !seen_live => {
                if started.elapsed() > Duration::from_secs(20) {
                    break Err(anyhow::anyhow!("the call did not start (see the notices)"));
                }
            }
        }
    };
    *phone.live_call.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = tx.close().await;
    result
}

async fn next_event(rx: Option<&mut tokio::sync::broadcast::Receiver<vesper::Stamped>>) -> vesper::Stamped {
    let Some(rx) = rx else { return std::future::pending().await };
    loop {
        match rx.recv().await {
            Ok(ev) => return ev,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return std::future::pending().await,
        }
    }
}

#[cfg(test)]
#[path = "phone_tests.rs"]
mod tests;
