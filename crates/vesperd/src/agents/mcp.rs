//! VESPER as an MCP server: the Model Context Protocol's Streamable HTTP
//! transport at `/mcp` (JSON-RPC 2.0 over POST, answered as JSON; no
//! server-initiated stream, so `GET` is 405). Any MCP client connects:
//!
//! ```bash
//! claude mcp add --transport http vesper https://vesper.example.com/mcp --header "Authorization: Bearer vsp_…"
//! ```
//!
//! Tools are listed by what the caller's token allows (scopes `read`,
//! `calls`, `phone`, `learn`); resources give the status, the playbook and
//! any call; two prompts help an agent brief or review calls.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use serde_json::{json, Value};

use super::{Caller, Hub};
use crate::phone::DialRequest;

/// Protocol versions this server speaks (newest first).
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn routes(hub: Arc<Hub>) -> Router {
    Router::new().route("/mcp", post(handle).get(no_stream).delete(end_session)).with_state(hub)
}

async fn no_stream() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST, DELETE")], "this server answers each POST directly; it opens no event stream").into_response()
}

async fn end_session() -> Response {
    StatusCode::OK.into_response()
}

/// A page elsewhere must not drive VESPER through a visitor's browser:
/// an `Origin`, when sent, must be this host.
pub(super) fn origin_ok(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    let host = headers.get("x-forwarded-host").or_else(|| headers.get(header::HOST)).and_then(|v| v.to_str().ok()).unwrap_or("");
    origin.split_once("://").is_some_and(|(_, o)| o.eq_ignore_ascii_case(host))
}

async fn handle(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if !origin_ok(&headers) {
        return (StatusCode::FORBIDDEN, "wrong origin").into_response();
    }
    let caller = match hub.caller(&headers, peer) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return json_rpc_reply(StatusCode::BAD_REQUEST, &error(Value::Null, -32700, &format!("parse error: {e}")), None),
    };
    let tz = headers.get("x-timezone-offset").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    let batch = message.is_array();
    let messages = if let Value::Array(items) = message { items } else { vec![message] };
    let mut replies = Vec::new();
    let mut session = None;
    for m in messages {
        // Responses and notifications get no answer.
        let Some(method) = m.get("method").and_then(|v| v.as_str()) else { continue };
        let Some(id) = m.get("id").cloned() else { continue };
        let params = m.get("params").cloned().unwrap_or(Value::Null);
        if method == "initialize" {
            session = Some(uuid::Uuid::new_v4().simple().to_string());
        }
        replies.push(match dispatch(&hub, &caller, method, &params, tz).await {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => error(id, code, &message),
        });
    }
    if replies.is_empty() {
        return StatusCode::ACCEPTED.into_response();
    }
    let body = if batch { Value::Array(replies) } else { replies.remove(0) };
    json_rpc_reply(StatusCode::OK, &body, session)
}

fn json_rpc_reply(status: StatusCode, body: &Value, session: Option<String>) -> Response {
    let mut res = (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response();
    if let Some(s) = session.and_then(|s| HeaderValue::from_str(&s).ok()) {
        res.headers_mut().insert("mcp-session-id", s);
    }
    res
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

type Rpc = Result<Value, (i64, String)>;

async fn dispatch(hub: &Hub, caller: &Caller, method: &str, params: &Value, tz: i32) -> Rpc {
    match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = if VERSIONS.contains(&asked) { asked } else { VERSIONS[1] };
            let cfg = hub.config();
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false }, "resources": { "subscribe": false, "listChanged": false }, "prompts": { "listChanged": false } },
                "serverInfo": { "name": "vesper", "title": format!("{} voice agent", cfg.interop.name), "version": env!("CARGO_PKG_VERSION") },
                "instructions": "VESPER is a real-time voice agent. Use it to place phone calls that hold a conversation toward a goal (place_phone_call), \
to steer the call in progress (say_in_call, tell_call, interrupt_call, end_call), and to learn how calls went: list_calls, get_call (transcript, \
summary, mood, quality), get_analytics (trends by day/week/month), get_playbook (lessons VESPER follows) and get_decisions (what it changed and why). \
Phone numbers are E.164, e.g. +14155550123.",
            })).map(|mut v| {
                // A token that may make tools learns how they are made.
                if caller.allows("tools") {
                    v["instructions"] = format!("{}\n\nIt can also make its own tools (list_tools, test_tool, save_tool, delete_tool, add_mcp_server). {}", v["instructions"].as_str().unwrap_or_default(), crate::maker::ABOUT).into();
                }
                v
            })
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut listed: Vec<Value> = tools().into_iter().filter(|t| caller.allows(t.scope)).map(|t| t.describe()).collect();
            if caller.allows("tools") {
                listed.extend(maker_tools());
            }
            Ok(json!({ "tools": listed }))
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if is_maker_tool(name) {
                if !caller.allows("tools") {
                    return Ok(tool_error(&format!("this token may not use {name} (it needs the `tools` scope)")));
                }
                let (text, failed) = crate::maker::run(&hub.backbone, name, &args).await;
                return Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }));
            }
            let Some(tool) = tools().into_iter().find(|t| t.name == name) else { return Err((-32602, format!("unknown tool `{name}`"))) };
            if !caller.allows(tool.scope) {
                return Ok(tool_error(&format!("this token may not use {name} (it needs the `{}` scope)", tool.scope)));
            }
            Ok(match call_tool(hub, caller, name, &args, tz).await {
                Ok(v) => tool_result(v),
                Err(e) => tool_error(&e),
            })
        }
        "resources/list" => Ok(json!({ "resources": [
            { "uri": "vesper://status", "name": "status", "title": "Live status", "description": "The call in progress and what VESPER can do now", "mimeType": "application/json" },
            { "uri": "vesper://playbook", "name": "playbook", "title": "Playbook", "description": "The lessons VESPER follows in every call", "mimeType": "text/markdown" },
            { "uri": "vesper://analytics/week", "name": "analytics-week", "title": "This week", "description": "Call trends over the last 7 days", "mimeType": "application/json" },
            { "uri": "vesper://jobs", "name": "jobs", "title": "Background jobs", "description": "Analyses, reflections and other background work, and their state", "mimeType": "application/json" },
        ] })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [
            { "uriTemplate": "vesper://calls/{call_id}", "name": "call", "title": "A call", "description": "One call's transcript, analysis, mood and reflection", "mimeType": "application/json" },
        ] })),
        "resources/read" => {
            if !caller.allows("read") {
                return Err((-32603, "this token may not read (it needs the `read` scope)".into()));
            }
            let uri = params["uri"].as_str().unwrap_or("");
            let (mime, text) = match uri {
                "vesper://status" => ("application/json", hub.status().to_string()),
                "vesper://playbook" => {
                    let p = hub.playbook().await.map_err(|e| (-32603, e))?;
                    ("text/markdown", p["prompt"].as_str().unwrap_or("No lessons yet.").to_string())
                }
                "vesper://analytics/week" => ("application/json", hub.analytics(vesper_insight::trends::Bucket::Day, 7, tz).await.map_err(|e| (-32603, e))?.to_string()),
                "vesper://jobs" => ("application/json", hub.jobs(None, None, 50).await.map_err(|e| (-32603, e))?.to_string()),
                u if u.starts_with("vesper://calls/") => ("application/json", hub.call(&u["vesper://calls/".len()..]).await.map_err(|e| (-32002, e))?.to_string()),
                _ => return Err((-32002, format!("no resource {uri}"))),
            };
            Ok(json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] }))
        }
        "prompts/list" => Ok(json!({ "prompts": [
            { "name": "brief_a_call", "title": "Brief a phone call", "description": "Turn a goal into instructions for a phone call VESPER places", "arguments": [{ "name": "goal", "description": "What the call must achieve", "required": true }, { "name": "to", "description": "The number to call (E.164)", "required": true }] },
            { "name": "review_calls", "title": "Review recent calls", "description": "Review how recent calls went and what VESPER should change", "arguments": [{ "name": "days", "description": "How many days back (default 7)", "required": false }] },
        ] })),
        "prompts/get" => {
            let args = &params["arguments"];
            let text = match params["name"].as_str().unwrap_or("") {
                "brief_a_call" => format!(
                    "Place a phone call with VESPER to {} to achieve this goal: {}.\nWrite clear `instructions` for the call (who VESPER is calling on behalf of, the goal, what to ask, what to confirm, when to end politely) and a short `greeting`, then call place_phone_call. Afterwards use get_call to read the transcript and outcome.",
                    args["to"].as_str().unwrap_or("the number"),
                    args["goal"].as_str().unwrap_or("the goal")
                ),
                "review_calls" => format!(
                    "Review VESPER's calls from the last {} days: call get_analytics, then get_call on the calls with the lowest quality or the most negative mood. Summarise what went well, what went wrong, and propose playbook notes (add_playbook_note) for clear, general lessons.",
                    args["days"].as_str().unwrap_or("7")
                ),
                other => return Err((-32602, format!("unknown prompt `{other}`"))),
            };
            Ok(json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] }))
        }
        "logging/setLevel" | "notifications/initialized" => Ok(json!({})),
        _ => Err((-32601, format!("method not found: {method}"))),
    }
}

fn tool_result(v: Value) -> Value {
    let text = serde_json::to_string_pretty(&v).unwrap_or_default();
    let mut out = json!({ "content": [{ "type": "text", "text": text }], "isError": false });
    if v.is_object() {
        out["structuredContent"] = v;
    }
    out
}

fn tool_error(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// The tool-making actions ([`crate::maker`]), described like the others.
fn maker_tools() -> Vec<Value> {
    let mut all = crate::maker::declarations().as_array().cloned().unwrap_or_default();
    for t in &mut all {
        let name = t["name"].as_str().unwrap_or_default().to_string();
        let (read_only, destructive, open_world) = match name.as_str() {
            "list_tools" => (true, false, false),
            "delete_tool" => (false, true, false),
            "save_tool" => (false, false, false),
            _ => (false, false, true), // test_tool and add_mcp_server reach out
        };
        let title = name.replace('_', " ");
        t["annotations"] = json!({ "title": title, "readOnlyHint": read_only, "destructiveHint": destructive, "idempotentHint": read_only, "openWorldHint": open_world });
        t["title"] = title.into();
    }
    all
}

/// Whether `name` is one of the tool-making actions ([`crate::maker`]).
fn is_maker_tool(name: &str) -> bool {
    crate::maker::declarations().as_array().is_some_and(|d| d.iter().any(|t| t["name"] == name))
}

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    scope: &'static str,
    schema: Value,
    read_only: bool,
    destructive: bool,
    open_world: bool,
}

impl Tool {
    fn describe(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.schema,
            "annotations": { "title": self.title, "readOnlyHint": self.read_only, "destructiveHint": self.destructive, "idempotentHint": self.read_only, "openWorldHint": self.open_world },
        })
    }
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false })
}

fn tools() -> Vec<Tool> {
    // Steering tools act on this live call (none: the newest; see vesper_status).
    let call_id = json!({ "type": "string", "description": "The live call (from vesper_status); empty: the newest" });
    let t = |name, title, description, scope, schema, read_only, destructive, open_world| Tool { name, title, description, scope, schema, read_only, destructive, open_world };
    vec![
        t("vesper_status", "Status", "The call in progress (phase, who said what lately, latency) and whether phone calls are set up.", "read", obj(json!({}), &[]), true, false, false),
        t("list_calls", "List calls", "Past calls, newest first, with each call's summary, outcome, quality (0-100) and caller mood (-1..1).", "read", obj(json!({ "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 }, "search": { "type": "string", "description": "Only calls whose transcript or number contains this" } }), &[]), true, false, false),
        t("get_call", "Get a call", "One call's full transcript, summary, outcome, issues, caller mood per line, measured quality and VESPER's reflection on it.", "read", obj(json!({ "call_id": { "type": "string", "description": "The call's id (from list_calls)" } }), &["call_id"]), true, false, false),
        t("get_analytics", "Analytics", "Trends over time: calls, minutes, quality, caller sentiment, answer delays, interruptions, cost, outcomes, emotions, a weekday-by-hour heatmap and top topics and issues.", "read", obj(json!({ "period": { "type": "string", "enum": ["hour", "day", "week", "month"], "default": "day", "description": "Bucket size" }, "days": { "type": "integer", "minimum": 1, "maximum": 730, "default": 30, "description": "How far back" } }), &[]), true, false, false),
        t("get_playbook", "Playbook", "The lessons from earlier calls that VESPER follows in every call, and the exact text added to its prompt.", "read", obj(json!({}), &[]), true, false, false),
        t("get_decisions", "Decisions", "VESPER's decision history: every lesson or setting change, why it was made, from which call, how later calls judged it, and its status.", "read", obj(json!({ "status": { "type": "string", "enum": ["proposed", "active", "superseded", "reverted", "rejected"] }, "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 50 } }), &[]), true, false, false),
        t("get_decision_graph", "Decision graph", "The decision history as a graph (a mind map): decisions as nodes, how they refine, extend, supersede or revert each other, the calls that prompted them, and how later calls judged them.", "read", obj(json!({ "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 300 } }), &[]), true, false, false),
        t("place_phone_call", "Place a phone call", "Call a phone number; VESPER holds the conversation by itself following `instructions` (the goal, what to ask, what to confirm). Returns at once with the call's token; with wait=true it returns when the call ends, with the transcript and outcome.", "phone", obj(json!({ "to": { "type": "string", "description": "E.164 number, e.g. +14155550123" }, "instructions": { "type": "string", "description": "What the call is for and how to handle it" }, "greeting": { "type": "string", "description": "VESPER's first words when they answer" }, "flow": { "type": "string", "description": "A configured call flow to follow (optional)" }, "agent": { "type": "string", "description": "The agent (by id, see vesper_status) that holds the call (optional: the first)" }, "wait": { "type": "boolean", "default": false, "description": "Wait for the call to end (up to wait_minutes)" }, "wait_minutes": { "type": "integer", "minimum": 1, "maximum": 30, "default": 10 } }), &["to", "instructions"]), false, false, true),
        t("end_call", "End the call", "End a call in progress (a phone call is hung up): `call_id`, else the newest.", "calls", obj(json!({ "call_id": call_id }), &[]), false, true, false),
        t("say_in_call", "Say in the call", "Speak this text verbatim in a call in progress, right after what VESPER is saying now.", "calls", obj(json!({ "text": { "type": "string" }, "call_id": call_id }), &["text"]), false, false, false),
        t("tell_call", "Tell the call", "Give VESPER a piece of news during the call (e.g. 'The taxi has arrived'); it answers it in its own words as a turn.", "calls", obj(json!({ "text": { "type": "string" }, "call_id": call_id }), &["text"]), false, false, false),
        t("interrupt_call", "Interrupt", "Cut VESPER off mid-sentence in a call in progress, as if the caller had spoken.", "calls", obj(json!({ "call_id": call_id }), &[]), false, false, false),
        t("teach_answer", "Teach an answer", "Teach the live call an answer to a likely question; when the caller asks something that means the same, VESPER can say it at once.", "calls", obj(json!({ "question": { "type": "string" }, "answer": { "type": "string", "description": "Written to be spoken" }, "call_id": call_id }), &["question", "answer"]), false, false, false),
        t("add_playbook_note", "Add a lesson", "Add a note VESPER follows in every future call (a short instruction for live voice conversations).", "learn", obj(json!({ "note": { "type": "string", "maxLength": 400 }, "category": { "type": "string", "enum": ["tone", "brevity", "accuracy", "turn_taking", "latency", "knowledge", "flow", "empathy", "clarity", "other"], "default": "other" }, "priority": { "type": "integer", "minimum": 1, "maximum": 3, "default": 2 }, "why": { "type": "string" } }), &["note"]), false, false, false),
        t("decide", "Decide", "Accept or reject a proposed decision, revert an active one, or restore a retired one. Accepting a setting proposal changes that setting.", "learn", obj(json!({ "decision_id": { "type": "string" }, "action": { "type": "string", "enum": ["accept", "reject", "revert", "restore"] }, "why": { "type": "string" } }), &["decision_id", "action"]), false, true, false),
        t("reflect_on_call", "Reflect on a call", "Ask VESPER to reflect on a past call again (in the background); see get_decisions afterwards.", "learn", obj(json!({ "call_id": { "type": "string" } }), &["call_id"]), false, false, false),
    ]
}

fn s(args: &Value, key: &str) -> String {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
}

async fn call_tool(hub: &Hub, caller: &Caller, name: &str, args: &Value, tz: i32) -> Result<Value, String> {
    let n = |key: &str, default: u64| args.get(key).and_then(|v| v.as_u64()).unwrap_or(default);
    let who = caller.label("mcp");
    match name {
        "vesper_status" => Ok(hub.status()),
        "list_calls" => hub.calls(n("limit", 20) as usize, Some(s(args, "search"))).await,
        "get_call" => hub.call(&s(args, "call_id")).await,
        "get_analytics" => {
            let bucket = vesper_insight::trends::Bucket::parse(&s(args, "period")).unwrap_or(vesper_insight::trends::Bucket::Day);
            hub.analytics(bucket, n("days", 30) as u32, tz).await
        }
        "get_playbook" => hub.playbook().await,
        "get_decision_graph" => hub.graph(n("limit", 300) as usize).await,
        "get_decisions" => hub.decisions(Some(s(args, "status")).filter(|x| !x.is_empty()), n("limit", 50) as usize).await,
        "place_phone_call" => {
            let req = DialRequest { to: s(args, "to"), instructions: Some(s(args, "instructions")), greeting: Some(s(args, "greeting")), flow: Some(s(args, "flow")), requested_by: Some(who), agent: Some(s(args, "agent")) };
            let dialed = hub.phone.dial(req).await?;
            if !args.get("wait").and_then(|v| v.as_bool()).unwrap_or(false) {
                return Ok(json!({ "status": "dialing", "token": dialed.token, "provider_call_id": dialed.provider_call_id, "to": dialed.to, "next": "use vesper_status to follow it and get_call once it ends" }));
            }
            let budget = Duration::from_secs(n("wait_minutes", 10).clamp(1, 30) * 60);
            follow_call(hub, &dialed.token, budget).await
        }
        "end_call" => hub.end_call(Some(&s(args, "call_id"))).await,
        "say_in_call" => hub.say(Some(&s(args, "call_id")), &s(args, "text")).await,
        "tell_call" => hub.tell(Some(&s(args, "call_id")), &s(args, "text")).await,
        "interrupt_call" => hub.interrupt(Some(&s(args, "call_id"))),
        "teach_answer" => hub.teach(Some(&s(args, "call_id")), &s(args, "question"), &s(args, "answer")).await,
        "add_playbook_note" => hub.add_note(&s(args, "note"), &Some(s(args, "category")).filter(|c| !c.is_empty()).unwrap_or_else(|| "other".into()), n("priority", 2) as u8, &s(args, "why"), &who).await,
        "decide" => hub.decide(&s(args, "decision_id"), &s(args, "action"), &s(args, "why"), &who).await,
        "reflect_on_call" => hub.reflect(&s(args, "call_id")),
        other => Err(format!("unknown tool {other}")),
    }
}

/// Follow a dialled call to its end: how it went, with its transcript and analysis.
pub async fn follow_call(hub: &Hub, token: &str, budget: Duration) -> Result<Value, String> {
    let started = tokio::time::Instant::now();
    let mut status = hub.phone.status(token).ok_or("the call is not being followed")?;
    // Until it is answered (and live), or it ends without a conversation.
    let call_id = loop {
        if let Some(id) = hub.wait_live(token, Duration::from_millis(500)).await {
            break id;
        }
        let s = status.borrow_and_update().clone();
        if s.is_over() {
            return Ok(json!({ "status": s.state, "detail": s.detail, "answered": false }));
        }
        if started.elapsed() > Duration::from_secs(90) {
            let _ = hub.phone.hang_up(Some(token)).await;
            return Ok(json!({ "status": "no-answer", "answered": false }));
        }
        tokio::select! {
            _ = status.changed() => {}
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    };
    let left = budget.saturating_sub(started.elapsed());
    let Some(record) = hub.wait_ended(call_id, left).await else {
        return Ok(json!({ "status": "in-progress", "call_id": call_id, "next": "still talking: use get_call later" }));
    };
    let insight = hub.wait_analysis(call_id, Duration::from_secs(90)).await;
    Ok(json!({
        "status": "completed",
        "answered": true,
        "call_id": call_id,
        "seconds": record.duration_secs(),
        "transcript": super::transcript_text(&record),
        "summary": insight.as_ref().map(|i| i.analysis.summary.clone()),
        "outcome": insight.as_ref().map(|i| i.analysis.outcome.clone()),
        "quality": insight.as_ref().map(|i| i.quality.score),
        "mood": insight.as_ref().map(|i| &i.mood),
        "follow_ups": insight.as_ref().map(|i| &i.analysis.follow_ups),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_valid_schema_and_a_known_scope() {
        let names: Vec<&str> = tools().iter().map(|t| t.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "tool names are unique");
        for t in tools() {
            assert!(crate::tokens::SCOPES.contains(&t.scope), "{}", t.name);
            assert_eq!(t.schema["type"], "object");
            for r in t.schema["required"].as_array().unwrap() {
                assert!(t.schema["properties"].get(r.as_str().unwrap()).is_some(), "{} requires an unknown {r}", t.name);
            }
            assert!(t.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }

    #[test]
    fn origins_must_match_the_host() {
        let mut h = HeaderMap::new();
        assert!(origin_ok(&h), "no origin: not a browser");
        h.insert(header::HOST, "vesper.example.com".parse().unwrap());
        h.insert(header::ORIGIN, "https://vesper.example.com".parse().unwrap());
        assert!(origin_ok(&h));
        h.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!origin_ok(&h));
    }
}
