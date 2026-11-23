//! VESPER for other agents. One [`Hub`] holds what VESPER can do for
//! someone else — report its status, history and analytics, steer the live
//! call, place phone calls, learn — and two protocols expose it:
//!
//! - [`mcp`]: the Model Context Protocol (Streamable HTTP at `/mcp`), for
//!   Claude Code, Codex, Antigravity, Grok, OpenClaw, Hermes or any MCP client;
//! - [`a2a`]: the Agent2Agent protocol (JSON-RPC at `/a2a`, agent card at
//!   `/.well-known/agent-card.json`), for agent frameworks and orchestrators.
//!
//! The web app uses the same hub through its WebSocket ops. Every remote
//! caller proves itself with a token ([`crate::tokens`]); a client on this
//! machine with no proxy in between may skip it (`[interop] allow_loopback`).

pub mod a2a;
pub mod mcp;
#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use uuid::Uuid;
use vesper_insight::trends::{Bucket, Range};
use vesper_link::{AppConfig, CallRecord, HistoryStore, Speaker};

use crate::backbone::{Backbone, Cmd, Learn, Live, Which};
use crate::phone::{DialRequest, Phone};
use crate::tokens::{Token, Tokens};

/// Who is calling an agent endpoint.
#[derive(Debug, Clone)]
pub enum Caller {
    /// A client on this machine, no proxy in between: every scope.
    Local,
    Token(Token),
}

impl Caller {
    pub fn allows(&self, scope: &str) -> bool {
        match self {
            Caller::Local => true,
            Caller::Token(t) => t.allows(scope),
        }
    }

    /// For records: `mcp:<token name>`, `a2a:local`…
    pub fn label(&self, protocol: &str) -> String {
        match self {
            Caller::Local => format!("{protocol}:local"),
            Caller::Token(t) => format!("{protocol}:{}", t.name),
        }
    }
}

/// What VESPER can do for others.
pub struct Hub {
    pub backbone: Backbone,
    pub learn: Option<Learn>,
    pub tokens: Arc<Tokens>,
    pub phone: Arc<Phone>,
}

/// A failure an agent is told about, in words.
pub type Outcome = Result<Value, String>;

fn unauthorized(message: &str) -> Response {
    (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer realm=\"vesper\"")], axum::Json(json!({ "error": message }))).into_response()
}

impl Hub {
    pub fn config(&self) -> Arc<AppConfig> {
        self.backbone.config.borrow().clone()
    }

    /// Who this request is from, or the 401 to answer with.
    #[allow(clippy::result_large_err)] // the error is the response itself, returned at once
    pub fn caller(&self, headers: &HeaderMap, peer: SocketAddr) -> Result<Caller, Response> {
        let cfg = self.config();
        if !cfg.interop.enabled {
            return Err((StatusCode::NOT_FOUND, "agent access is off ([interop] enabled)").into_response());
        }
        if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
            let secret = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")).unwrap_or("").trim();
            // The machine's own MCP token (shown in the web app) may do everything.
            if crate::maker::is_token(secret) {
                return Ok(Caller::Local);
            }
            return match self.tokens.check(secret) {
                Some(t) => Ok(Caller::Token(t)),
                None => Err(unauthorized("unknown or revoked token")),
            };
        }
        // Directly from this machine (no proxy has forwarded it).
        let proxied = headers.contains_key("x-forwarded-for") || headers.contains_key("x-vesper-proxy") || headers.contains_key("forwarded");
        if cfg.interop.allow_loopback && peer.ip().is_loopback() && !proxied {
            return Ok(Caller::Local);
        }
        Err(unauthorized("send a VESPER agent token: Authorization: Bearer vsp_… (make one in the web app: Settings → Agent access)"))
    }

    /// The base URL agents reach this vesperd at: `[interop] public_url`,
    /// else from the request (the portal's forwarded host and prefix).
    pub fn base_url(&self, headers: &HeaderMap) -> String {
        let cfg = self.config();
        if !cfg.interop.public_url.trim().is_empty() {
            return cfg.interop.public_url.trim().trim_end_matches('/').to_string();
        }
        let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(|v| v.split(',').next().unwrap_or("").trim().to_string()).filter(|v| !v.is_empty());
        let proto = h("x-forwarded-proto").unwrap_or_else(|| "http".into());
        let host = h("x-forwarded-host").or_else(|| h("host")).unwrap_or_else(|| "localhost".into());
        let prefix = h("x-forwarded-prefix").unwrap_or_default();
        format!("{proto}://{host}{}", prefix.trim_end_matches('/'))
    }

    fn insight(&self) -> Result<&Learn, String> {
        self.learn.as_ref().ok_or_else(|| "call insight is unavailable (its database did not open)".to_string())
    }

    // ── Reading ──────────────────────────────────────────────────────────

    /// The live calls (`call`: the newest) and what VESPER can do right now.
    pub fn status(&self) -> Value {
        let cfg = self.config();
        let live = self.backbone.live.borrow().clone();
        let calls: Vec<Value> = live.iter().map(|l| {
            let snap = l.observer.snapshot().borrow().clone();
            let record = l.record.lock().unwrap_or_else(|p| p.into_inner()).clone();
            json!({
                "id": l.call_id,
                "agent": l.agent_name,
                "channel": l.channel,
                "peer": l.peer,
                "phase": snap.phase,
                "turns": snap.counters.turns,
                "latency_ms": snap.latency.response,
                "seconds": record.duration_secs(),
                "transcript_tail": record.transcript.iter().rev().take(8).rev().map(line).collect::<Vec<_>>(),
            })
        }).collect();
        json!({
            "agent": cfg.interop.name,
            "call": calls.last(),
            "calls": calls,
            "agents": cfg.agents().iter().map(|a| json!({ "id": a.id, "name": a.name, "flow": a.flow })).collect::<Vec<_>>(),
            "phone": self.phone.readiness(),
            "llm": vesper_link::route(&cfg.llm.provider, &cfg.llm.model),
            "voice": vesper_link::route(&cfg.tts.provider, &cfg.tts.model),
            "flows": cfg.flows.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
            "insight": { "enabled": cfg.insight.enabled, "reflect": cfg.insight.reflect },
        })
    }

    /// Past calls, newest first (with their insight when there is one).
    pub async fn calls(&self, limit: usize, search: Option<String>) -> Outcome {
        let store = self.learn.as_ref().map(|l| l.insight.clone());
        tokio::task::spawn_blocking(move || {
            let history = HistoryStore::open_default().map_err(|e| e.to_string())?;
            let needle = search.map(|s| s.to_lowercase()).filter(|s| !s.is_empty());
            let calls: Vec<Value> = history
                .list()
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|r| needle.as_ref().is_none_or(|n| r.transcript.iter().any(|e| e.text.to_lowercase().contains(n.as_str())) || r.peer.as_deref().is_some_and(|p| p.contains(n.as_str()))))
                .take(limit.clamp(1, 200))
                .map(|r| {
                    let fact = store.as_ref().and_then(|s| s.fact(&r.id.to_string()).ok().flatten());
                    json!({
                        "id": r.id,
                        "started_at": r.started_at,
                        "seconds": r.duration_secs(),
                        "channel": r.channel,
                        "direction": r.direction,
                        "peer": r.peer,
                        "first_words": r.transcript.iter().find(|e| matches!(e.speaker, Speaker::User)).map(|e| e.text.chars().take(120).collect::<String>()),
                        "summary": fact.as_ref().and_then(|f| f.summary.clone()),
                        "outcome": fact.as_ref().and_then(|f| f.outcome.clone()),
                        "quality": fact.as_ref().map(|f| f.quality),
                        "sentiment": fact.as_ref().and_then(|f| f.sentiment_avg),
                    })
                })
                .collect();
            Ok(json!({ "calls": calls }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// One call: its transcript and everything insight knows about it.
    pub async fn call(&self, id: &str) -> Outcome {
        let id: Uuid = id.trim().parse().map_err(|_| format!("`{id}` is not a call id"))?;
        let store = self.learn.as_ref().map(|l| l.insight.clone());
        tokio::task::spawn_blocking(move || {
            let record = HistoryStore::open_default().map_err(|e| e.to_string())?.get(id).ok_or_else(|| format!("no call {id}"))?;
            let insight = store.and_then(|s| s.call(&id.to_string()).ok().flatten());
            Ok(json!({
                "id": record.id,
                "started_at": record.started_at,
                "ended_at": record.ended_at,
                "seconds": record.duration_secs(),
                "channel": record.channel,
                "direction": record.direction,
                "peer": record.peer,
                "requested_by": record.requested_by,
                "transcript": record.transcript.iter().map(line).collect::<Vec<_>>(),
                "analysis": insight.as_ref().map(|i| &i.analysis),
                "quality": insight.as_ref().map(|i| &i.quality),
                "mood": insight.as_ref().map(|i| &i.mood),
                "metrics": insight.as_ref().map(|i| &i.metrics),
                "reflection": insight.as_ref().and_then(|i| i.reflection.clone()),
            }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// Trends and totals over the last `days`.
    pub async fn analytics(&self, bucket: Bucket, days: u32, tz_offset_min: i32) -> Outcome {
        let store = self.insight()?.insight.clone();
        let now = chrono::Utc::now().timestamp_millis();
        let range = Range { from_ms: now - i64::from(days.clamp(1, 730)) * 86_400_000, to_ms: now + 1, tz_offset_min };
        tokio::task::spawn_blocking(move || vesper_insight::trends::dashboard(&store, bucket, &range).map(|d| serde_json::to_value(d).unwrap_or_default()).map_err(|e| format!("{e:#}"))).await.map_err(|e| e.to_string())?
    }

    /// The notes VESPER follows in every call, and the prompt text they make.
    pub async fn playbook(&self) -> Outcome {
        let store = self.insight()?.insight.clone();
        let max = self.config().insight.max_notes as usize;
        tokio::task::spawn_blocking(move || {
            let notes = store.playbook(max).map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "notes": notes, "prompt": vesper_insight::render_playbook(&notes, 2_400) }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn decisions(&self, status: Option<String>, limit: usize) -> Outcome {
        let store = self.insight()?.insight.clone();
        tokio::task::spawn_blocking(move || {
            let list = store.decisions(&vesper_insight::store::DecisionFilter { status, limit, ..Default::default() }).map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "decisions": list }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn graph(&self, limit: usize) -> Outcome {
        let store = self.insight()?.insight.clone();
        tokio::task::spawn_blocking(move || store.graph(limit.clamp(1, 1_000)).map(|g| serde_json::to_value(g).unwrap_or_default()).map_err(|e| format!("{e:#}"))).await.map_err(|e| e.to_string())?
    }

    pub async fn jobs(&self, status: Option<String>, kind: Option<String>, limit: usize) -> Outcome {
        let jobs = self.insight()?.jobs.clone();
        tokio::task::spawn_blocking(move || {
            let filter = vesper_jobs::ListFilter { status: status.as_deref().and_then(vesper_jobs::Status::parse), kind, limit, before_id: None };
            Ok(json!({ "jobs": jobs.list(&filter).map_err(|e| format!("{e:#}"))?, "stats": jobs.stats().map_err(|e| format!("{e:#}"))? }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    // ── The live call ────────────────────────────────────────────────────

    /// Live call `id`, or (none given) the newest.
    fn live_call(&self, id: Option<&str>) -> Result<Live, String> {
        let live = self.backbone.live.borrow();
        match id.map(str::trim).filter(|i| !i.is_empty()) {
            Some(id) => live.iter().find(|l| l.call_id.to_string() == id).cloned().ok_or_else(|| format!("no live call `{id}`")),
            None => live.last().cloned().ok_or_else(|| "no call is running".to_string()),
        }
    }

    fn director(&self, call: Option<&str>) -> Result<vesper::Director, String> {
        self.live_call(call).map(|l| l.director)
    }

    /// Speak `text` verbatim in a live call (after what is being said).
    pub async fn say(&self, call: Option<&str>, text: &str) -> Outcome {
        self.director(call)?.insert_speech(text.to_string()).await.map_err(|e| e.to_string())?;
        Ok(json!({ "queued": "speech" }))
    }

    /// Tell a live call's LLM something; it answers it as a turn.
    pub async fn tell(&self, call: Option<&str>, text: &str) -> Outcome {
        self.director(call)?.insert_event(text.to_string()).await.map_err(|e| e.to_string())?;
        Ok(json!({ "queued": "event" }))
    }

    pub fn interrupt(&self, call: Option<&str>) -> Outcome {
        let cut = self.director(call)?.interrupt();
        Ok(json!({ "interrupted": cut }))
    }

    pub async fn teach(&self, call: Option<&str>, question: &str, answer: &str) -> Outcome {
        self.director(call)?.cache_answer(question.to_string(), answer.to_string()).await.map_err(|e| e.to_string())?;
        Ok(json!({ "taught": question }))
    }

    pub async fn end_call(&self, call: Option<&str>) -> Outcome {
        let l = self.live_call(call)?;
        let phone = l.channel == "phone";
        self.backbone.send(Cmd::EndCall(Which::Call(l.call_id)));
        if phone {
            // The session ends either way; this makes sure the line does too.
            let _ = self.phone.hang_up(None).await;
        }
        Ok(json!({ "ending": true }))
    }

    // ── Phone ────────────────────────────────────────────────────────────

    pub async fn dial(&self, req: DialRequest) -> Outcome {
        let dialed = self.phone.dial(req).await?;
        Ok(serde_json::to_value(dialed).unwrap_or_default())
    }

    /// Wait (at most `timeout`) for the call started with `tag` to go live.
    pub async fn wait_live(&self, tag: &str, timeout: Duration) -> Option<Uuid> {
        let mut live = self.backbone.live.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(l) = live.borrow_and_update().iter().find(|l| l.tag.as_deref() == Some(tag)) {
                return Some(l.call_id);
            }
            tokio::select! {
                r = live.changed() => if r.is_err() { return None },
                _ = tokio::time::sleep_until(deadline) => return None,
            }
        }
    }

    /// Wait (at most `timeout`) for call `id` to end; its saved record.
    pub async fn wait_ended(&self, id: Uuid, timeout: Duration) -> Option<CallRecord> {
        let mut live = self.backbone.live.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let still = live.borrow_and_update().iter().any(|l| l.call_id == id);
            if !still {
                // Saved off the actor: give it a moment.
                for _ in 0..20 {
                    if let Some(r) = tokio::task::spawn_blocking(move || HistoryStore::open_default().ok()?.get(id)).await.ok().flatten() {
                        return Some(r);
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                return None;
            }
            tokio::select! {
                r = live.changed() => if r.is_err() { return None },
                _ = tokio::time::sleep_until(deadline) => return None,
            }
        }
    }

    /// Wait (at most `timeout`) for call `id`'s analysis; its insight.
    pub async fn wait_analysis(&self, id: Uuid, timeout: Duration) -> Option<vesper_insight::store::CallInsight> {
        let learn = self.learn.as_ref()?;
        if let Ok(Some(job)) = learn.jobs.find(crate::learn::ANALYZE, &id.to_string()) {
            let _ = learn.jobs.wait(job.id, timeout).await;
        }
        let store = learn.insight.clone();
        tokio::task::spawn_blocking(move || store.call(&id.to_string()).ok().flatten()).await.ok().flatten()
    }

    // ── Learning ─────────────────────────────────────────────────────────

    pub async fn add_note(&self, note: &str, category: &str, priority: u8, why: &str, who: &str) -> Outcome {
        let store = self.insight()?.insight.clone();
        let (note, category, why, who) = (note.to_string(), category.to_string(), why.to_string(), who.to_string());
        tokio::task::spawn_blocking(move || vesper_insight::reflect::add_note(&store, &note, &category, priority, &why, &who).map(|d| serde_json::to_value(d).unwrap_or_default()).map_err(|e| format!("{e:#}")))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn edit_note(&self, id: &str, note: &str, priority: Option<u8>) -> Outcome {
        let store = self.insight()?.insight.clone();
        let (id, note) = (id.to_string(), note.to_string());
        tokio::task::spawn_blocking(move || match store.edit_note(&id, &note, priority) {
            Ok(true) => Ok(json!({ "edited": id })),
            Ok(false) => Err(format!("no note {id}")),
            Err(e) => Err(format!("{e:#}")),
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// Accept, reject, revert or restore a decision. Accepting a setting
    /// proposal changes the setting (for the next call).
    pub async fn decide(&self, id: &str, action: &str, why: &str, who: &str) -> Outcome {
        let store = self.insight()?.insight.clone();
        let (id, action, why, who) = (id.to_string(), action.to_string(), why.to_string(), who.to_string());
        let decided = tokio::task::spawn_blocking(move || vesper_insight::reflect::act(&store, &id, &action, &why, &who).map_err(|e| format!("{e:#}"))).await.map_err(|e| e.to_string())??;
        if decided.kind == "setting" && decided.status == "active" {
            self.apply_setting(&decided.change)?;
        }
        Ok(serde_json::to_value(decided).unwrap_or_default())
    }

    /// Change one tunable setting (`{"path": "blueprint.x", "to": 900}`) through the settings flow.
    fn apply_setting(&self, change: &Value) -> Result<(), String> {
        let path = change["path"].as_str().ok_or("the change names no setting")?;
        let to = change["to"].clone();
        let mut settings = self.config().settings().map_err(|e| format!("{e:#}"))?;
        let mut at = &mut settings;
        let parts: Vec<&str> = path.split('.').collect();
        for p in &parts[..parts.len() - 1] {
            at = at.get_mut(*p).ok_or_else(|| format!("no setting {path}"))?;
        }
        let last = parts[parts.len() - 1];
        // Keep integers integers.
        let value = match (at.get(last), to.as_f64()) {
            (Some(Value::Number(n)), Some(f)) if n.is_u64() || n.is_i64() => json!(f.round() as i64),
            _ => to,
        };
        at[last] = value;
        self.backbone.send(Cmd::SaveSettings(settings));
        Ok(())
    }

    pub fn reflect(&self, call_id: &str) -> Outcome {
        let id: Uuid = call_id.trim().parse().map_err(|_| format!("`{call_id}` is not a call id"))?;
        let jobs = &self.insight()?.jobs;
        let job = crate::learn::enqueue_fresh(jobs, crate::learn::REFLECT, &id.to_string(), json!({ "call_id": id })).map_err(|e| format!("{e:#}"))?;
        Ok(json!({ "job": job }))
    }

    pub fn reanalyze(&self, call_id: &str) -> Outcome {
        let id: Uuid = call_id.trim().parse().map_err(|_| format!("`{call_id}` is not a call id"))?;
        let jobs = &self.insight()?.jobs;
        let job = crate::learn::enqueue_fresh(jobs, crate::learn::ANALYZE, &id.to_string(), json!({ "call_id": id })).map_err(|e| format!("{e:#}"))?;
        Ok(json!({ "job": job }))
    }

    pub fn consolidate(&self) -> Outcome {
        let jobs = &self.insight()?.jobs;
        let key = chrono::Utc::now().format("%Y-%m-%dT%H:%M").to_string();
        let job = crate::learn::enqueue_fresh(jobs, crate::learn::CONSOLIDATE, &key, json!({})).map_err(|e| format!("{e:#}"))?;
        Ok(json!({ "job": job }))
    }
}

/// A transcript line for an agent: `{speaker, text, at_s, …}`.
pub fn line(e: &vesper_link::history::TranscriptEntry) -> Value {
    let who = match e.speaker {
        Speaker::User => "caller",
        Speaker::Assistant if e.filler => "vesper_backchannel",
        Speaker::Assistant => "vesper",
        Speaker::Agent => "agent",
    };
    let mut v = json!({ "speaker": who, "text": e.text });
    if let Some(t) = e.from_ms {
        v["at_s"] = json!((t as f64 / 100.0).round() / 10.0);
    }
    if e.interrupted {
        v["cut_off"] = json!(true);
    }
    v
}

/// A transcript as plain text (`CALLER: …` / `VESPER: …`).
pub fn transcript_text(r: &CallRecord) -> String {
    r.transcript
        .iter()
        .filter(|e| !e.filler)
        .map(|e| {
            let who = match e.speaker {
                Speaker::User => "CALLER",
                Speaker::Assistant => "VESPER",
                Speaker::Agent => "AGENT",
            };
            format!("{who}: {}", e.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}
