//! VESPER as an A2A agent (Agent2Agent protocol, v0.3, JSON-RPC transport).
//!
//! - `GET /.well-known/agent-card.json` (and the older `agent.json`): the
//!   agent card — skills, the endpoint, bearer auth.
//! - `POST /a2a`: `message/send`, `message/stream` (SSE), `tasks/get`,
//!   `tasks/cancel`, `tasks/resubscribe` (SSE). Push notifications are not
//!   offered.
//!
//! Skills: **phone_call** (a long task: dialling → in the call → completed,
//! with the transcript and the analysis as artifacts), **call_insights**
//! (questions about past calls, answered from the analytics), **live_call**
//! (say / tell / interrupt / end in the call in progress) and **playbook**.
//! A message may name its skill in a data part (`{"skill": "phone_call",
//! "to": "+1…", "instructions": "…"}`); plain text is routed by System 2
//! (or by simple rules without a model). Tasks are kept in `a2a.sqlite`.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures::Stream;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tracing::{info, warn};

use super::{Caller, Hub};
use crate::phone::DialRequest;

pub const PROTOCOL_VERSION: &str = "0.3.0";

/// The most a blocking `message/send` waits for a phone call to finish.
const BLOCKING_LIMIT: Duration = Duration::from_secs(20 * 60);

/// A2A's error codes.
const TASK_NOT_FOUND: i64 = -32001;
const NOT_CANCELABLE: i64 = -32002;
const PUSH_UNSUPPORTED: i64 = -32003;

pub struct A2a {
    hub: Arc<Hub>,
    tasks: Tasks,
}

pub fn routes(hub: Arc<Hub>, data: &Path) -> anyhow::Result<Router> {
    let a2a = Arc::new(A2a { hub, tasks: Tasks::open(&data.join("a2a.sqlite"))? });
    Ok(Router::new()
        .route("/.well-known/agent-card.json", get(card))
        .route("/.well-known/agent.json", get(card))
        .route("/a2a", post(rpc))
        .with_state(a2a))
}

// ── The agent card ───────────────────────────────────────────────────────

async fn card(State(a): State<Arc<A2a>>, headers: HeaderMap) -> Response {
    let cfg = a.hub.config();
    if !cfg.agents.enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let base = a.hub.base_url(&headers);
    let io = json!(["text/plain", "application/json"]);
    let skill = |id: &str, name: &str, description: &str, tags: Value, examples: Value| json!({ "id": id, "name": name, "description": description, "tags": tags, "examples": examples, "inputModes": io, "outputModes": io });
    let body = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "name": cfg.agents.name,
        "description": cfg.agents.description,
        "url": format!("{base}/a2a"),
        "preferredTransport": "JSONRPC",
        "additionalInterfaces": [{ "url": format!("{base}/a2a"), "transport": "JSONRPC" }],
        "provider": { "organization": cfg.agents.name, "url": base },
        "version": env!("CARGO_PKG_VERSION"),
        "capabilities": { "streaming": true, "pushNotifications": false, "stateTransitionHistory": true },
        "securitySchemes": { "bearer": { "type": "http", "scheme": "bearer", "description": "A VESPER agent token (web app: Settings → Agents)" } },
        "security": [{ "bearer": [] }],
        "defaultInputModes": io,
        "defaultOutputModes": io,
        "skills": [
            skill("phone_call", "Phone call", "Call a phone number and hold a natural voice conversation toward a goal. The task runs while the call lasts and completes with the transcript, a summary, the outcome and the caller's mood.", json!(["voice", "phone", "telephony", "outbound"]), json!(["Call +14155550123 and confirm Sam's appointment for Tuesday at 3 pm", "{\"skill\":\"phone_call\",\"to\":\"+14155550123\",\"instructions\":\"Confirm the order and its delivery date\"}"])),
            skill("call_insights", "Call insights", "Answer questions about past calls: how they went, quality, caller sentiment and emotion, latency, outcomes, trends by day, week or month, and what VESPER learned.", json!(["analytics", "sentiment", "quality", "history"]), json!(["How did yesterday's calls go?", "Which topics frustrate callers most this month?"])),
            skill("live_call", "Live call control", "Speak into or steer the call in progress: say a sentence, tell VESPER some news to answer, interrupt, or end the call.", json!(["voice", "live", "control"]), json!(["Say: your order has shipped", "{\"skill\":\"live_call\",\"action\":\"tell\",\"text\":\"The taxi has arrived\"}"])),
            skill("playbook", "Playbook", "Read the lessons VESPER follows in every call, or add one.", json!(["learning", "playbook"]), json!(["What lessons does VESPER follow?", "{\"skill\":\"playbook\",\"action\":\"add\",\"note\":\"Spell out confirmation codes letter by letter\"}"])),
        ],
    });
    ([(header::CONTENT_TYPE, "application/json"), (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")], body.to_string()).into_response()
}

// ── JSON-RPC ─────────────────────────────────────────────────────────────

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn rpc_ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn json_reply(body: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

async fn rpc(State(a): State<Arc<A2a>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    // As for /mcp: a page elsewhere must not place calls through a visitor's browser.
    if !super::mcp::origin_ok(&headers) {
        return (StatusCode::FORBIDDEN, "wrong origin").into_response();
    }
    let caller = match a.hub.caller(&headers, peer) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return json_reply(rpc_error(&Value::Null, -32700, &format!("parse error: {e}"))),
    };
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    match method {
        "message/send" => json_reply(match a.send(&caller, &params, false).await {
            Ok((result, _)) => rpc_ok(&id, result),
            Err((code, msg)) => rpc_error(&id, code, &msg),
        }),
        "message/stream" => match a.send(&caller, &params, true).await {
            Ok((first, Some(task_id))) => stream(a.clone(), id, Some(first), task_id).into_response(),
            // Answered at once (a message): one event, and the stream ends.
            Ok((first, None)) => sse_once(id, first).into_response(),
            Err((code, msg)) => json_reply(rpc_error(&id, code, &msg)),
        },
        "tasks/get" => {
            let task_id = params["id"].as_str().unwrap_or("");
            json_reply(match a.tasks.get(task_id) {
                Some(mut t) => {
                    if let Some(n) = params["historyLength"].as_u64() {
                        if let Some(h) = t["history"].as_array_mut() {
                            let keep = h.len().saturating_sub(n as usize);
                            h.drain(..keep);
                        }
                    }
                    rpc_ok(&id, t)
                }
                None => rpc_error(&id, TASK_NOT_FOUND, "task not found"),
            })
        }
        "tasks/cancel" => json_reply(match a.cancel(&caller, params["id"].as_str().unwrap_or("")).await {
            Ok(t) => rpc_ok(&id, t),
            Err((code, msg)) => rpc_error(&id, code, &msg),
        }),
        "tasks/resubscribe" => {
            let task_id = params["id"].as_str().unwrap_or("").to_string();
            match a.tasks.get(&task_id) {
                Some(t) => stream(a.clone(), id, Some(t), task_id).into_response(),
                None => json_reply(rpc_error(&id, TASK_NOT_FOUND, "task not found")),
            }
        }
        m if m.starts_with("tasks/pushNotificationConfig/") => json_reply(rpc_error(&id, PUSH_UNSUPPORTED, "push notifications are not supported; use message/stream or tasks/get")),
        "agent/getAuthenticatedExtendedCard" => json_reply(rpc_error(&id, -32004, "no extended card")),
        _ => json_reply(rpc_error(&id, -32601, &format!("method not found: {method}"))),
    }
}

fn sse_once(id: Value, result: Value) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let ev = SseEvent::default().data(rpc_ok(&id, result).to_string());
    Sse::new(futures::stream::iter([Ok(ev)]))
}

/// Stream a task's events until it is final.
fn stream(a: Arc<A2a>, id: Value, first: Option<Value>, task_id: String) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let mut rx = a.tasks.subscribe(&task_id);
    let s = async_stream(move |tx| async move {
        let mut done = false;
        if let Some(f) = first {
            done = is_final_task(&f);
            let _ = tx.send(rpc_ok(&id, f)).await;
        }
        // Already over (an old task, or one that ended before we listened):
        // its final state, and nothing more will come (nor its channel be closed).
        let over = if done { None } else { a.tasks.get(&task_id).filter(is_final_task) };
        if done || over.is_some() {
            a.tasks.live.lock().unwrap_or_else(|p| p.into_inner()).remove(&task_id);
            if let Some(t) = over {
                let _ = tx.send(rpc_ok(&id, t)).await;
            }
            return;
        }
        loop {
            match tokio::time::timeout(Duration::from_secs(30 * 60), rx.recv()).await {
                Ok(Ok(ev)) => {
                    let last = ev["final"].as_bool().unwrap_or(false);
                    if tx.send(rpc_ok(&id, ev)).await.is_err() || last {
                        return;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                _ => return,
            }
        }
    });
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

/// A stream fed by a task through a channel.
fn async_stream<F, Fut>(f: F) -> impl Stream<Item = Result<SseEvent, Infallible>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<Value>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel::<Value>(32);
    tokio::spawn(f(tx));
    futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (Ok(SseEvent::default().data(v.to_string())), rx)) })
}

fn is_final_task(t: &Value) -> bool {
    matches!(t["status"]["state"].as_str().unwrap_or(""), "completed" | "canceled" | "failed" | "rejected")
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// An agent message with these parts.
fn agent_message(task: Option<&str>, context: &str, parts: Vec<Value>) -> Value {
    let mut m = json!({ "kind": "message", "role": "agent", "messageId": new_id(), "contextId": context, "parts": parts });
    if let Some(t) = task {
        m["taskId"] = json!(t);
    }
    m
}

fn text(t: &str) -> Value {
    json!({ "kind": "text", "text": t })
}

fn data(d: Value) -> Value {
    json!({ "kind": "data", "data": d })
}

type Rpc = Result<(Value, Option<String>), (i64, String)>;

/// What a message asks for.
#[derive(Debug, Clone, PartialEq)]
enum Intent {
    Phone { to: String, instructions: String, greeting: Option<String>, flow: Option<String> },
    Insights { question: String },
    Live { action: String, text: String },
    Playbook { add: Option<String> },
}

impl A2a {
    /// Handle `message/send` (and the start of `message/stream`): the result
    /// and, for a task, its id.
    async fn send(self: &Arc<Self>, caller: &Caller, params: &Value, streaming: bool) -> Rpc {
        let message = params.get("message").cloned().ok_or((-32602, "params.message is missing".to_string()))?;
        let parts = message["parts"].as_array().cloned().unwrap_or_default();
        if parts.is_empty() {
            return Err((-32602, "the message has no parts".into()));
        }
        let texts: Vec<&str> = parts.iter().filter(|p| p["kind"] == "text" || p.get("text").is_some()).filter_map(|p| p["text"].as_str()).collect();
        let datas: Vec<&Value> = parts.iter().filter(|p| p["kind"] == "data").map(|p| &p["data"]).collect();
        let context = message["contextId"].as_str().map(str::to_string).unwrap_or_else(new_id);
        let said = texts.join("\n");
        let intent = match datas.iter().find_map(|d| from_data(d)) {
            Some(i) => i,
            None if said.trim().is_empty() => return Err((-32602, "send text, or a data part naming a skill".into())),
            None => self.route(&said).await,
        };
        info!(target: "vesperd", caller = %caller.label("a2a"), ?intent, "🤝 A2A request");
        match intent {
            Intent::Phone { to, instructions, greeting, flow } => {
                if !caller.allows("phone") {
                    return Err((-32004, "this token may not place phone calls (it needs the `phone` scope)".into()));
                }
                let blocking = params["configuration"]["blocking"].as_bool().unwrap_or(false) && !streaming;
                let task_id = new_id();
                let task = json!({
                    "kind": "task", "id": task_id, "contextId": context,
                    "status": { "state": "submitted", "timestamp": now() },
                    "history": [message], "artifacts": [],
                    "metadata": { "skill": "phone_call", "to": to },
                });
                self.tasks.put(&task);
                let me = self.clone();
                let who = caller.label("a2a");
                let (tid, ctx) = (task_id.clone(), context.clone());
                let worker = tokio::spawn(async move { me.phone_task(&tid, &ctx, DialRequest { to, instructions: Some(instructions), greeting, flow, requested_by: Some(who) }).await });
                if blocking {
                    let _ = tokio::time::timeout(BLOCKING_LIMIT, worker).await;
                }
                Ok((self.tasks.get(&task_id).unwrap_or(task), Some(task_id)))
            }
            Intent::Insights { question } => {
                if !caller.allows("read") {
                    return Err((-32004, "this token may not read call data (it needs the `read` scope)".into()));
                }
                Ok((self.insights(&context, &question).await, None))
            }
            Intent::Live { action, text: words } => {
                if !caller.allows("calls") {
                    return Err((-32004, "this token may not steer calls (it needs the `calls` scope)".into()));
                }
                let done = match action.as_str() {
                    "say" => self.hub.say(&words).await,
                    "tell" => self.hub.tell(&words).await,
                    "interrupt" => self.hub.interrupt(),
                    "end" => self.hub.end_call().await,
                    other => Err(format!("unknown action `{other}` (say, tell, interrupt or end)")),
                };
                let reply = match done {
                    Ok(_) => format!("Done: {action}{}", if words.is_empty() { String::new() } else { format!(" \u{201c}{words}\u{201d}") }),
                    Err(e) => format!("Could not {action}: {e}"),
                };
                Ok((agent_message(None, &context, vec![text(&reply)]), None))
            }
            Intent::Playbook { add } => match add {
                Some(note) => {
                    if !caller.allows("learn") {
                        return Err((-32004, "this token may not change the playbook (it needs the `learn` scope)".into()));
                    }
                    let reply = match self.hub.add_note(&note, "other", 2, "", &caller.label("a2a")).await {
                        Ok(d) => agent_message(None, &context, vec![text(&format!("Added to the playbook: \u{201c}{note}\u{201d}")), data(d)]),
                        Err(e) => agent_message(None, &context, vec![text(&format!("Not added: {e}"))]),
                    };
                    Ok((reply, None))
                }
                None => {
                    if !caller.allows("read") {
                        return Err((-32004, "this token may not read (it needs the `read` scope)".into()));
                    }
                    let p = self.hub.playbook().await.map_err(|e| (-32603, e))?;
                    let words = p["prompt"].as_str().unwrap_or("VESPER has no lessons yet.").to_string();
                    Ok((agent_message(None, &context, vec![text(&words), data(p)]), None))
                }
            },
        }
    }

    /// Route plain text to a skill: System 2 when there is one, else rules.
    async fn route(&self, said: &str) -> Intent {
        let cfg = self.hub.config();
        let brains = crate::learn::brains_untraced(&cfg);
        if let Some(brain) = brains.deep() {
            let system = "You route requests to VESPER, a voice agent. Skills: phone_call (place a call: needs `to`, an E.164 number like +14155550123, and `instructions`: the goal and how to handle the call; optional `greeting`), \
call_insights (`question` about past calls, quality, sentiment, trends), live_call (`action`: say|tell|interrupt|end, `text` for say/tell, in the call in progress), \
playbook (`add`: a lesson to add, or null to read it). Answer JSON only: {\"skill\": \"…\", …its arguments}.";
            if let Ok(v) = vesper_insight::brain::ask_json(brain.as_ref(), system, said).await {
                if let Some(i) = from_data(&v) {
                    return i;
                }
            }
        }
        rules(said)
    }

    /// Run a phone-call task to its end.
    async fn phone_task(self: Arc<Self>, task_id: &str, context: &str, req: DialRequest) {
        let to = req.to.clone();
        let update = |state: &str, words: &str| {
            let status = json!({ "state": state, "timestamp": now(), "message": agent_message(Some(task_id), context, vec![text(words)]) });
            self.tasks.status(task_id, context, status, matches!(state, "completed" | "failed" | "canceled" | "rejected"));
        };
        let dialed = match self.hub.phone.dial(req).await {
            Ok(d) => d,
            Err(e) => return update("failed", &format!("The call could not be placed: {e}")),
        };
        self.tasks.patch(task_id, |t| t["metadata"]["token"] = json!(dialed.token));
        update("working", &format!("Calling {to}…"));
        let Some(mut status) = self.hub.phone.status(&dialed.token) else { return update("failed", "the call is not being followed") };
        let started = tokio::time::Instant::now();
        let call_id = loop {
            if self.tasks.get(task_id).is_some_and(|t| t["status"]["state"] == "canceled") {
                // Cancelled while it was being placed, the line would ring on for nobody.
                let _ = self.hub.phone.hang_up(Some(&dialed.token)).await;
                return;
            }
            if let Some(id) = self.hub.wait_live(&dialed.token, Duration::from_millis(500)).await {
                break id;
            }
            let s = status.borrow_and_update().clone();
            if s.is_over() {
                let why = match s.state.as_str() {
                    "busy" => "The line was busy.".to_string(),
                    "no-answer" => "Nobody answered.".to_string(),
                    "canceled" => "The call was cancelled before it was answered.".to_string(),
                    other => format!("The call did not connect ({other}{}).", s.detail.map(|d| format!(", {d}")).unwrap_or_default()),
                };
                return update("failed", &why);
            }
            if started.elapsed() > Duration::from_secs(90) {
                let _ = self.hub.phone.hang_up(Some(&dialed.token)).await;
                return update("failed", "Nobody answered.");
            }
            tokio::select! {
                _ = status.changed() => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        };
        self.tasks.patch(task_id, |t| t["metadata"]["call_id"] = json!(call_id));
        update("working", &format!("In the call with {to}."));
        let Some(record) = self.hub.wait_ended(call_id, BLOCKING_LIMIT).await else {
            return update("failed", "The call outlasted the task's time limit; see call_insights for it later.");
        };
        if self.tasks.get(task_id).is_some_and(|t| t["status"]["state"] == "canceled") {
            return;
        }
        update("working", "The call ended; reviewing it…");
        let transcript = super::transcript_text(&record);
        self.tasks.artifact(task_id, context, json!({ "artifactId": new_id(), "name": "transcript", "description": "What was said", "parts": [text(&transcript)] }));
        let insight = self.hub.wait_analysis(call_id, Duration::from_secs(120)).await;
        let summary = match &insight {
            Some(i) => {
                self.tasks.artifact(
                    task_id,
                    context,
                    json!({ "artifactId": new_id(), "name": "analysis", "description": "Summary, outcome, quality and the caller's mood", "parts": [data(json!({
                        "call_id": call_id, "seconds": record.duration_secs(), "summary": i.analysis.summary, "outcome": i.analysis.outcome,
                        "resolved": i.analysis.resolved, "quality": i.quality.score, "judged_quality": i.analysis.quality, "mood": i.mood,
                        "issues": i.analysis.issues, "follow_ups": i.analysis.follow_ups, "topics": i.analysis.topics,
                    }))] }),
                );
                format!("{} Outcome: {}.", i.analysis.summary, i.analysis.outcome.replace('_', " "))
            }
            None => format!("The call with {to} lasted {} s.", record.duration_secs()),
        };
        update("completed", &summary);
    }

    /// Answer a question about past calls from the analytics.
    async fn insights(&self, context: &str, question: &str) -> Value {
        let overview = self.hub.analytics(vesper_insight::trends::Bucket::Day, 30, 0).await.unwrap_or_default();
        let calls = self.hub.calls(15, None).await.unwrap_or_default();
        let playbook = self.hub.playbook().await.unwrap_or_default();
        let facts = json!({
            "last_30_days": overview.get("overview"), "previous_30_days": overview.get("previous"),
            "emotions": overview.get("emotions"), "topics": overview.get("topics"), "issues": overview.get("issues"),
            "recent_calls": calls.get("calls"), "playbook": playbook.get("notes").map(|n| n.as_array().map(|a| a.iter().map(|d| d["change"]["note"].clone()).collect::<Vec<_>>())),
        });
        let cfg = self.hub.config();
        let brains = crate::learn::brains_untraced(&cfg);
        let answer = match brains.deep() {
            Some(b) => b
                .ask("You answer questions about VESPER's calls from the data given (JSON). Be specific and brief; quote numbers; say when the data does not tell.", &format!("Data: {facts}\n\nQuestion: {question}"))
                .await
                .unwrap_or_else(|e| format!("I could not think about it ({e}); the data is attached.")),
            None => {
                let o = &facts["last_30_days"];
                format!(
                    "In the last 30 days: {} calls, {} minutes, measured quality {}, caller sentiment {}. (No model is set up to answer in words; the data is attached.)",
                    o["calls"], o["minutes"], o["quality"], o["sentiment"]
                )
            }
        };
        agent_message(None, context, vec![text(answer.trim()), data(facts)])
    }

    async fn cancel(&self, caller: &Caller, task_id: &str) -> Result<Value, (i64, String)> {
        let task = self.tasks.get(task_id).ok_or((TASK_NOT_FOUND, "task not found".to_string()))?;
        if is_final_task(&task) {
            return Err((NOT_CANCELABLE, format!("the task is already {}", task["status"]["state"].as_str().unwrap_or("over"))));
        }
        if !caller.allows("phone") && !caller.allows("calls") {
            return Err((-32004, "this token may not cancel calls".into()));
        }
        // In the call: end it. Still ringing: hang it up.
        if let Some(id) = task["metadata"]["call_id"].as_str() {
            // Only this task's own call, if it is still the live one.
            let ours = self.hub.backbone.live.borrow().as_ref().is_some_and(|l| l.call_id.to_string() == id);
            if ours {
                let _ = self.hub.end_call().await;
            }
        } else if let Some(token) = task["metadata"]["token"].as_str() {
            let _ = self.hub.phone.hang_up(Some(token)).await;
        }
        let context = task["contextId"].as_str().unwrap_or("").to_string();
        let status = json!({ "state": "canceled", "timestamp": now(), "message": agent_message(Some(task_id), &context, vec![text("Cancelled.")]) });
        self.tasks.status(task_id, &context, status, true);
        Ok(self.tasks.get(task_id).unwrap_or(task))
    }
}

/// A skill named in a data part (or a router's answer).
fn from_data(d: &Value) -> Option<Intent> {
    let s = |k: &str| d.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    match d.get("skill").and_then(|v| v.as_str())? {
        "phone_call" => Some(Intent::Phone { to: normalise_number(&s("to")?)?, instructions: s("instructions").or_else(|| s("purpose")).unwrap_or_else(|| "Have a friendly, helpful conversation.".into()), greeting: s("greeting"), flow: s("flow") }),
        "call_insights" => Some(Intent::Insights { question: s("question").unwrap_or_else(|| "How have the calls gone lately?".into()) }),
        "live_call" => Some(Intent::Live { action: s("action").unwrap_or_else(|| "say".into()), text: s("text").unwrap_or_default() }),
        "playbook" => Some(Intent::Playbook { add: s("add").or_else(|| s("note")).filter(|_| s("action").as_deref() != Some("read")) }),
        _ => None,
    }
}

/// `+1 (415) 555-0123` → `+14155550123`, if it is a number at all.
fn normalise_number(s: &str) -> Option<String> {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    let n = format!("+{digits}");
    (s.trim_start().starts_with('+') && vesper_link::sections::is_e164(&n)).then_some(n)
}

/// Routing without a model: a number and a calling word make a phone call.
fn rules(said: &str) -> Intent {
    let lower = said.to_lowercase();
    let number = said.split(|c: char| !(c.is_ascii_digit() || "+()- ".contains(c))).filter_map(|chunk| chunk.find('+').and_then(|i| normalise_number(&chunk[i..]))).next();
    if let Some(to) = number {
        if ["call", "ring", "phone", "dial"].iter().any(|w| lower.contains(w)) {
            return Intent::Phone { to, instructions: said.trim().to_string(), greeting: None, flow: None };
        }
    }
    for (prefix, action) in [("say:", "say"), ("say ", "say"), ("tell the caller", "tell"), ("tell:", "tell")] {
        // Compared on `said` itself: lower case may change its length (`K` → `k`).
        if said.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
            let words = said[prefix.len()..].trim().trim_start_matches(':').trim().to_string();
            return Intent::Live { action: action.into(), text: words };
        }
    }
    if lower.starts_with("end the call") || lower.starts_with("hang up") {
        return Intent::Live { action: "end".into(), text: String::new() };
    }
    if lower.contains("playbook") || lower.contains("lessons") {
        return Intent::Playbook { add: None };
    }
    Intent::Insights { question: said.trim().to_string() }
}

// ── Tasks ────────────────────────────────────────────────────────────────

/// Tasks, kept in SQLite (they outlive a restart) and streamed to subscribers.
struct Tasks {
    db: Mutex<Connection>,
    live: Mutex<HashMap<String, broadcast::Sender<Value>>>,
}

impl Tasks {
    fn open(path: &Path) -> anyhow::Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS task (id TEXT PRIMARY KEY, context_id TEXT NOT NULL, state TEXT NOT NULL, updated_at_ms INTEGER NOT NULL, body TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS task_updated ON task (updated_at_ms);",
        )?;
        // Tasks that were working when the process stopped cannot finish now.
        let t = now();
        let mut q = db.prepare("SELECT id, body FROM task WHERE state IN ('submitted', 'working')")?;
        let orphans: Vec<(String, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        drop(q);
        for (id, body) in orphans {
            let mut task: Value = serde_json::from_str(&body).unwrap_or_default();
            task["status"] = json!({ "state": "failed", "timestamp": t, "message": agent_message(Some(&id), task["contextId"].as_str().unwrap_or(""), vec![text("VESPER restarted while this task ran.")]) });
            db.execute("UPDATE task SET state = 'failed', body = ?1 WHERE id = ?2", params![task.to_string(), id])?;
        }
        // Keep a month.
        db.execute("DELETE FROM task WHERE updated_at_ms < ?1", params![chrono::Utc::now().timestamp_millis() - 30 * 86_400_000])?;
        Ok(Self { db: Mutex::new(db), live: Mutex::default() })
    }

    fn put(&self, task: &Value) {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(e) = db.execute(
            "INSERT OR REPLACE INTO task (id, context_id, state, updated_at_ms, body) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![task["id"].as_str().unwrap_or(""), task["contextId"].as_str().unwrap_or(""), task["status"]["state"].as_str().unwrap_or(""), chrono::Utc::now().timestamp_millis(), task.to_string()],
        ) {
            warn!(target: "vesperd", "an A2A task was not saved: {e}");
        }
    }

    fn get(&self, id: &str) -> Option<Value> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let body: Option<String> = db.query_row("SELECT body FROM task WHERE id = ?1", params![id], |r| r.get(0)).optional().ok().flatten();
        body.and_then(|b| serde_json::from_str(&b).ok())
    }

    fn patch(&self, id: &str, f: impl FnOnce(&mut Value)) -> Option<Value> {
        let mut t = self.get(id)?;
        f(&mut t);
        self.put(&t);
        Some(t)
    }

    fn subscribe(&self, id: &str) -> broadcast::Receiver<Value> {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).entry(id.to_string()).or_insert_with(|| broadcast::channel(64).0).subscribe()
    }

    fn emit(&self, id: &str, event: Value) {
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = live.get(id) {
            let _ = tx.send(event);
        }
    }

    fn status(&self, id: &str, context: &str, status: Value, last: bool) {
        // A cancelled task stays cancelled.
        let Some(t) = self.patch(id, |t| {
            if t["status"]["state"] != "canceled" {
                if let Some(m) = status.get("message").cloned() {
                    if let Some(h) = t["history"].as_array_mut() {
                        h.push(m);
                    }
                }
                t["status"] = status.clone();
            }
        }) else {
            return;
        };
        self.emit(id, json!({ "kind": "status-update", "taskId": id, "contextId": context, "status": t["status"], "final": last || is_final_task(&t) }));
        if last {
            self.live.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        }
    }

    fn artifact(&self, id: &str, context: &str, artifact: Value) {
        self.patch(id, |t| {
            if let Some(a) = t["artifacts"].as_array_mut() {
                a.push(artifact.clone());
            }
        });
        self.emit(id, json!({ "kind": "artifact-update", "taskId": id, "contextId": context, "artifact": artifact, "lastChunk": true }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_route_plain_requests() {
        match rules("Please call +1 (415) 555-0123 and confirm the booking for 7pm") {
            Intent::Phone { to, instructions, .. } => {
                assert_eq!(to, "+14155550123");
                assert!(instructions.contains("confirm the booking"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(rules("Say: your order has shipped"), Intent::Live { action: "say".into(), text: "your order has shipped".into() });
        assert_eq!(rules("hang up please"), Intent::Live { action: "end".into(), text: String::new() });
        assert!(matches!(rules("How did calls go this week?"), Intent::Insights { .. }));
        assert!(matches!(rules("+14155550123 is my number"), Intent::Insights { .. }), "a number alone is no call");
    }

    #[test]
    fn data_parts_name_their_skill() {
        assert_eq!(from_data(&json!({ "skill": "phone_call", "to": "+14155550123", "instructions": "Confirm" })), Some(Intent::Phone { to: "+14155550123".into(), instructions: "Confirm".into(), greeting: None, flow: None }));
        assert_eq!(from_data(&json!({ "skill": "phone_call", "to": "4155550123" })), None, "numbers must be E.164");
        assert_eq!(from_data(&json!({ "skill": "playbook", "action": "read" })), Some(Intent::Playbook { add: None }));
        assert_eq!(from_data(&json!({ "skill": "nope" })), None);
    }

    #[test]
    fn tasks_persist_stream_and_fail_if_orphaned() {
        let dir = std::env::temp_dir().join(format!("vesper-a2a-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a2a.sqlite");
        let tasks = Tasks::open(&path).unwrap();
        let task = json!({ "kind": "task", "id": "t1", "contextId": "c1", "status": { "state": "submitted" }, "history": [], "artifacts": [] });
        tasks.put(&task);
        let mut rx = tasks.subscribe("t1");
        tasks.status("t1", "c1", json!({ "state": "working", "timestamp": now() }), false);
        assert_eq!(rx.try_recv().unwrap()["status"]["state"], "working");
        tasks.artifact("t1", "c1", json!({ "artifactId": "a", "parts": [] }));
        assert_eq!(rx.try_recv().unwrap()["kind"], "artifact-update");
        assert_eq!(tasks.get("t1").unwrap()["artifacts"].as_array().unwrap().len(), 1);
        drop(tasks);
        // A restart: the working task cannot finish any more.
        let again = Tasks::open(&path).unwrap();
        assert_eq!(again.get("t1").unwrap()["status"]["state"], "failed");
        let _ = std::fs::remove_dir_all(dir);
    }
}
