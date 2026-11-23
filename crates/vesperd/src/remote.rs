//! The remote door: the web app over WebSocket (`vesper-observe`). Calls it
//! starts run on the browser's mic + speaker; it also watches and steers any
//! call. No auth — bind beyond loopback only on a trusted network.

use tokio::sync::broadcast;
use tracing::info;
use vesper_link::config::RemoteConfig;
use vesper_link::local::Origin;
use vesper_observe::{Rates, Request, Server};

use std::sync::Arc;
use std::time::Duration;

use vesper_trace::Store;

use crate::backbone::{Backbone, Cmd, Update, Which};
use crate::session_runtime::AudioSource;

/// How often usage is re-read and, if it changed, published.
const USAGE_EVERY: Duration = Duration::from_secs(2);

/// `{"call": {task: usage}, "total": {task: usage}}` (off the async threads).
// ponytail: `call` is the oldest live call; with several, each tab's own call's usage would need per-client usage.
async fn usage(traces: Arc<Store>, call: Option<String>) -> Option<serde_json::Value> {
    tokio::task::spawn_blocking(move || {
        let call_usage = match &call {
            Some(id) => traces.usage(Some(id), None).ok()?,
            None => Default::default(),
        };
        let total = traces.usage(None, None).ok()?;
        Some(serde_json::json!({ "call": call_usage, "total": total, "live": call.is_some() }))
    })
    .await
    .ok()
    .flatten()
}

/// Open the door on `[remote] listen`; `None` when it is empty. With
/// `traces`, it also serves the recorded audio and publishes usage.
pub async fn open(backbone: &Backbone, cfg: &RemoteConfig, traces: Option<Arc<Store>>) -> anyhow::Result<Option<(String, tokio::task::JoinHandle<()>)>> {
    let listen = cfg.listen.trim();
    if listen.is_empty() {
        info!(target: "vesperd", "remote door closed ([remote] listen is empty)");
        return Ok(None);
    }
    let mut server = Server::bind(listen, cfg.control).await?;
    let addr = server.local_addr().to_string();
    info!(target: "vesperd", %addr, control = cfg.control, "🌐 remote door open (web app)");
    let mut requests = server.requests().expect("fresh server");
    if let Some(t) = &traces {
        server.serve_audio(t.audio_dir().to_path_buf());
    }
    server.serve_voice(crate::backbone::voice_dir());
    let current = Arc::new(std::sync::RwLock::new(vesper_link::AppConfig::default()));
    server.serve_api(api(traces.clone(), backbone.live.clone()));
    {
        let (backbone, token) = (backbone.clone(), crate::maker::token());
        server.serve_mcp(Arc::new(move |auth, body| Box::pin(crate::maker::mcp(backbone.clone(), token.clone(), auth, body))));
    }
    // The web app learns the enrolled voice (not its file path) and its fillers,
    // and VESPER's own voice and the fillers it says (from the config).
    let mut hello = backbone.hello().await?;
    // Each text to speech model's notes (its [tags]) become its own @tts.guide, once.
    if let Some(noted) = hello.config.with_model_notes(&crate::factory::tts_guides(&hello.config)) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        backbone.send(Cmd::SaveConfig(Box::new(noted.clone()), tx));
        if matches!(rx.await, Ok(Ok(()))) {
            hello.config = noted;
        }
    }
    server.settings(settings(&hello.config));
    *current.write().unwrap_or_else(|p| p.into_inner()) = hello.config.clone();
    let first_agent = agent(&hello.config);
    let voice_json = move |v: &vesper_link::local::Voice| serde_json::json!({ "enrolled": v.enrolled, "seconds": v.seconds, "agent": first_agent });
    let mut voice = voice_json(&hello.voice);
    let mut fillers = backbone.fillers.clone();
    let publish = |server: &Server, voice: &serde_json::Value, fillers: &serde_json::Value| {
        let mut v = voice.clone();
        v["fillers"] = fillers.clone();
        server.voice(v);
    };
    publish(&server, &voice, &fillers.borrow_and_update());
    let backbone = backbone.clone();
    let task = tokio::spawn(async move {
        let mut live = backbone.live.clone();
        let mut updates = backbone.updates.subscribe();
        let mut every = tokio::time::interval(USAGE_EVERY);
        let mut last = serde_json::Value::Null;
        let (checked, mut checks) = tokio::sync::mpsc::unbounded_channel();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut attached: Vec<String> = Vec::new();
        live.mark_changed(); // calls already live
        loop {
            tokio::select! {
                _ = every.tick(), if traces.is_some() => {
                    let call = live.borrow().first().map(|c| c.call_id.to_string());
                    if let Some(usage) = usage(traces.clone().expect("guarded"), call).await {
                        if usage != last {
                            server.usage(usage.clone());
                            last = usage;
                        }
                    }
                }
                r = live.changed() => {
                    if r.is_err() { return }
                    let now = live.borrow_and_update().clone();
                    for gone in attached.iter().filter(|id| !now.iter().any(|c| &c.call_id.to_string() == *id)) {
                        server.detach(gone);
                    }
                    for call in now.iter().filter(|c| !attached.contains(&c.call_id.to_string())) {
                        let audio = (call.origin == Origin::Remote).then_some(Rates { input_rate: call.rates.0, output_rate: call.rates.1 });
                        server.attach(&call.call_id.to_string(), &call.agent_name, call.token, call.observer.clone(), call.director.clone(), audio);
                    }
                    attached = now.iter().map(|c| c.call_id.to_string()).collect();
                }
                u = updates.recv() => match u {
                    Ok(Update::Failed(message)) | Ok(Update::Ended { reason: Some(message), .. }) => server.notice(message),
                    Ok(Update::Voice(v)) => {
                        let agent = voice["agent"].clone();
                        voice = voice_json(&v);
                        voice["agent"] = agent;
                        publish(&server, &voice, &fillers.borrow());
                    }
                    Ok(Update::Settings(config)) => {
                        // A new tool gets test cases written (and run, when safe) by itself.
                        let before: Vec<String> = current.read().unwrap_or_else(|p| p.into_inner()).tools.iter().map(|t| t.name.clone()).collect();
                        let new: Vec<_> = config.tools.iter().filter(|t| !before.contains(&t.name)).cloned().collect();
                        if !new.is_empty() {
                            let (tx, config) = (agent_tx.clone(), (*config).clone());
                            tokio::spawn(async move {
                                for tool in new {
                                    if crate::maker::has_tests(&tool.name).await {
                                        continue;
                                    }
                                    let _ = tx.send(serde_json::json!({ "tests": tool.name, "writing": true }));
                                    let cases = crate::maker::make_tests(&config, &tool).await;
                                    if let Ok(c) = &cases {
                                        crate::maker::tests_write(&tool.name, c.clone()).await;
                                    }
                                    let _ = tx.send(match cases { Ok(c) => serde_json::json!({ "tests": tool.name, "cases": c }), Err(e) => serde_json::json!({ "tests": tool.name, "error": e }) });
                                }
                            });
                        }
                        server.settings(settings(&config));
                        *current.write().unwrap_or_else(|p| p.into_inner()) = (*config).clone();
                        voice["agent"] = agent(&config);
                        publish(&server, &voice, &fillers.borrow());
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                Ok(()) = fillers.changed() => publish(&server, &voice, &fillers.borrow_and_update()),
                Some(check) = checks.recv() => server.checked(check),
                Some(step) = agent_rx.recv() => server.agent(step),
                Some(req) = requests.recv() => match req {
                    Request::StartCall { audio, agent, token } => backbone.send(Cmd::StartCall(Origin::Remote, AudioSource::Browser { mic: audio.mic, speaker: audio.speaker }, agent, token)),
                    Request::EndCall { call, token } => {
                        let which = match (call.and_then(|c| c.parse().ok()), token) {
                            (Some(id), _) => Which::Call(id),
                            (None, Some(t)) => Which::Token(t),
                            (None, None) => continue,
                        };
                        backbone.send(Cmd::EndCall(which));
                    }
                    Request::Enroll { pcm } => enroll(&backbone, |tx| Cmd::Enroll(pcm, tx)),
                    Request::ForgetVoice => enroll(&backbone, Cmd::ForgetVoice),
                    Request::AddFiller { text } => backbone.send(Cmd::AddFiller(text)),
                    Request::RemoveFiller { id } => backbone.send(Cmd::RemoveFiller(id)),
                    Request::SaveSettings { settings } => backbone.send(Cmd::SaveSettings(settings)),
                    Request::AgentMessage { id, messages } => {
                        let (backbone, tx) = (backbone.clone(), agent_tx.clone());
                        tokio::spawn(crate::maker::agent(backbone, id, messages, move |v| { let _ = tx.send(v); }));
                    }
                    Request::ToolOp { id, action, args } => {
                        let (backbone, tx) = (backbone.clone(), agent_tx.clone());
                        tokio::spawn(async move {
                            let (text, failed) = crate::maker::run(&backbone, &action, &args).await;
                            let _ = tx.send(serde_json::json!({ "id": id, "tool_op": true, "text": text, "failed": failed }));
                        });
                    }
                    Request::ProviderOp { id, action, args } => {
                        let (backbone, tx) = (backbone.clone(), agent_tx.clone());
                        tokio::spawn(crate::providers::op(backbone, id, action, args, move |mut v| {
                            v["provider_op"] = true.into();
                            let _ = tx.send(v);
                        }));
                    }
                    Request::CheckModel { id, provider, model, settings, preview, text } => {
                        let (config, checked) = (current.read().unwrap_or_else(|p| p.into_inner()).clone(), checked.clone());
                        tokio::spawn(async move {
                            let mut found = if preview { crate::check::preview(&config, &settings, &provider, model, &text).await } else { crate::check::model(&config, &settings, &provider, model).await };
                            found["id"] = id.into();
                            let _ = checked.send(found);
                        });
                    }
                },
            }
        }
    });
    Ok(Some((addr, task)))
}

/// VESPER's own voice and the fillers it says, for the web app.
fn agent(config: &vesper_link::AppConfig) -> serde_json::Value {
    serde_json::json!({ "provider": config.tts.provider, "model": config.tts.model, "voice": config.tts.voice, "fillers": config.judge.fillers })
}

/// The settings for the web app: what the config lets it see, the guide each
/// voice gives, and what the system prompt can name.
fn settings(config: &vesper_link::AppConfig) -> serde_json::Value {
    let mut s = config.settings().unwrap_or_default();
    s["tts_guides"] = crate::factory::tts_guides(config).into_iter().map(|(model, guide)| serde_json::json!({ "model": model, "guide": guide })).collect();
    s["flow_example"] = serde_json::to_value(vesper::conversation::ConversationDef::example()).unwrap_or_default();
    s["variables"] = vesper::context::source::VARIABLES.iter().map(|(name, about)| serde_json::json!({ "name": name, "about": about })).collect();
    s["media"] = serde_json::to_value(vesper::media::NAMES).unwrap_or_default();
    s["mcp_token"] = crate::maker::token().into();
    // What the editors suggest after `@x.` and in `@( )`.
    s["template_methods"] = vesper::template::METHODS.iter().map(|(on, name, about)| serde_json::json!({ "on": on, "name": name, "about": about })).collect();
    s["template_settings"] = vesper::context::source::MODULES.iter().map(|(name, about)| serde_json::json!({ "name": name, "about": about })).collect();
    // Each module's values now, for its settings page to show.
    s["module_values"] = config.module_values(None);
    s["module_built_ins"] = vesper_link::config::MODULE_BUILT_INS.iter().map(|(m, b)| (m.to_string(), serde_json::json!(b))).collect::<serde_json::Map<_, _>>().into();
    s
}

/// Send an enrollment command; a failure reaches the web app as a notice
/// (success arrives as the `voice` update).
fn enroll(backbone: &Backbone, cmd: impl FnOnce(crate::backbone::Reply) -> Cmd) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    backbone.send(cmd(tx));
    let updates = backbone.updates.clone();
    tokio::spawn(async move {
        if let Ok(Err(message)) = rx.await {
            let _ = updates.send(Update::Failed(message));
        }
    });
}

/// A call's events for the pipeline timeline, `{t, type, data}` in time
/// order, all on the call's clock (the recording's). The per-frame ones
/// become spans: speech (`vad_segment`; `other`: a voice that is not the
/// user's) and audio sent to the speaker (`playback_segment`), each
/// `{end, lag}`; the rest go as they came (as the live view gets them).
/// Speech and split hops are placed where their
/// audio is (`MicStarted` + `audio_ms`), not when the VAD decided; `lag` is
/// how much later it decided. Tokens are left out.
fn timeline(rows: &[serde_json::Value]) -> Vec<serde_json::Value> {
    const GAP_MS: i64 = 300; // frames closer than this are one span
    const FRAME_MS: i64 = 20;
    let mut out = Vec::new();
    // (start, end, lag at the start)
    type Run = Option<(i64, i64, i64)>;
    let (mut speech, mut other, mut play): (Run, Run, Run) = (None, None, None);
    let mut mic = None::<i64>;
    let span = |out: &mut Vec<serde_json::Value>, kind: &str, s: Option<(i64, i64, i64)>| {
        if let Some((a, b, lag)) = s {
            let other = kind == "other_voice"; // a voice that is not the user's: a speech span too
            out.push(serde_json::json!({ "t": a, "type": if other { "vad_segment" } else { kind }, "data": { "end": b + FRAME_MS, "lag": lag, "other": other } }));
        }
    };
    for r in rows {
        let (t, ty, data) = (r["t_ms"].as_i64().unwrap_or_default(), r["event"]["type"].as_str().unwrap_or_default(), &r["event"]["data"]);
        // Where the audio is on the call's clock (older calls: when it was decided).
        let at = match (mic, data["audio_ms"].as_i64()) {
            (Some(m), Some(a)) => m + a,
            _ => t,
        };
        let grow = |cur: &mut Option<(i64, i64, i64)>, out: &mut Vec<serde_json::Value>, kind: &str| match cur {
            Some((_, end, _)) if at - *end <= GAP_MS => *end = at,
            _ => {
                span(out, kind, cur.take());
                *cur = Some((at, at, t - at));
            }
        };
        match ty {
            "mic_started" => mic = Some(t),
            "vad_frame" if data["is_speech"] == true => grow(&mut speech, &mut out, "vad_segment"),
            "vad_frame" if data["other"] == true => grow(&mut other, &mut out, "other_voice"),
            "playback_queued" => grow(&mut play, &mut out, "playback_segment"),
            "vad_frame" | "assistant_token" | "llm_token_count" | "voices_split" => {} // voices_split: older calls
            _ => out.push(serde_json::json!({ "t": t, "type": ty, "data": data })),
        }
    }
    span(&mut out, "vad_segment", speech);
    span(&mut out, "other_voice", other);
    span(&mut out, "playback_segment", play);
    out.sort_by_key(|e| e["t"].as_i64().unwrap_or_default());
    out
}

/// `GET /api/calls`: past calls (newest first) with all-time latency and
/// usage. `/api/calls/<id>`: one call's record (transcript), latency, usage
/// and its events in plain words (`?all=1`: the quiet ones too).
/// `/api/calls/<id>/state?seq=N`: the call's whole state right after event N.
/// `/api/calls/<id>/timeline`: its events as `{t, type, data}` for the
/// pipeline timeline (without the per-frame ones the recording shows).
/// `/api/calls/live`: the live call's latency and usage;
/// `/api/calls/live/events?after=N`: its events after N, in plain words.
fn api(traces: Option<Arc<Store>>, live: tokio::sync::watch::Receiver<Vec<crate::backbone::Live>>) -> vesper_observe::Api {
    let log = crate::event_log::EventLog::new().map_err(|e| tracing::warn!(target: "vesperd", "no event log templates: {e:#}")).ok();
    Arc::new(move |full: &str| {
        let (path, query) = full.split_once('?').unwrap_or((full, ""));
        let arg = |key: &str| query.split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('=')).map(str::to_string);
        let all = arg("all").is_some_and(|v| v == "1");
        // One call's, or (`among`: a JSON list of call ids) those calls'.
        let stats_of = |call: Option<&str>, among: Option<&str>| match &traces {
            Some(t) => serde_json::json!({ "latency": t.latency(call, among).ok(), "usage": t.usage(call, among).ok() }),
            None => serde_json::json!({ "latency": null, "usage": null }),
        };
        let stats = |call: Option<&str>| stats_of(call, None);
        // Call `id`'s events after `after`, in plain words (the quiet ones with `all`).
        let events = |id: &str, after: u64| -> serde_json::Value {
            let (Some(t), Some(log)) = (&traces, &log) else { return serde_json::json!({ "events": [], "last": after }) };
            let rows = t.events(id, after).unwrap_or_default();
            let before = if after == 0 { serde_json::Value::Null } else { t.state_at(id, after).ok().flatten().unwrap_or_default() };
            let last = rows.last().and_then(|r| r["seq"].as_u64()).unwrap_or(after);
            let shown: Vec<serde_json::Value> = log.render(&rows, before).into_iter().filter(|r| all || r["quiet"] != true).collect();
            serde_json::json!({ "events": shown, "last": last })
        };
        // `?call=<id>`: that live call; else the oldest.
        let live_id = || {
            let calls = live.borrow();
            match arg("call") {
                Some(id) => calls.iter().find(|c| c.call_id.to_string() == id).map(|c| c.call_id.to_string()),
                None => calls.first().map(|c| c.call_id.to_string()),
            }
        };
        let history = vesper_link::HistoryStore::open_default().ok()?;
        match path.strip_prefix("/api/calls")?.trim_end_matches('/') {
            // `?agent=<id>`: only that agent's calls, and their latency and usage.
            "" => {
                let agent = arg("agent").filter(|a| !a.is_empty());
                let records: Vec<vesper_link::CallRecord> = history.list().ok()?.into_iter().filter(|r| agent.as_ref().is_none_or(|a| &r.agent == a)).collect();
                let calls: Vec<serde_json::Value> = records
                    .iter()
                    .map(|r| {
                        let first = r.transcript.iter().find(|e| matches!(e.speaker, vesper_link::history::Speaker::User)).map(|e| e.text.chars().take(80).collect::<String>());
                        let turns = r.transcript.iter().filter(|e| matches!(e.speaker, vesper_link::history::Speaker::User)).count();
                        serde_json::json!({ "id": r.id, "started_at": r.started_at, "ended_at": r.ended_at, "secs": r.duration_secs(), "preview": first, "turns": turns, "agent": r.agent, "agent_name": r.agent_name })
                    })
                    .collect();
                let among = agent.as_ref().map(|_| serde_json::to_string(&records.iter().map(|r| r.id.to_string()).collect::<Vec<_>>()).unwrap_or_default());
                let mut all = stats_of(None, among.as_deref());
                all["calls"] = calls.into();
                Some(all)
            }
            "/live" => {
                let id = live_id()?;
                let mut s = stats(Some(&id));
                s["id"] = id.into();
                Some(s)
            }
            "/live/events" => {
                let id = live_id()?;
                let mut e = events(&id, arg("after").and_then(|a| a.parse().ok()).unwrap_or(0));
                e["id"] = id.into();
                Some(e)
            }
            rest => {
                let rest = rest.trim_start_matches('/');
                if let Some(id) = rest.strip_suffix("/timeline") {
                    let id: uuid::Uuid = id.parse().ok()?;
                    let rows = traces.as_ref()?.events(&id.to_string(), 0).ok()?;
                    return Some(serde_json::json!({ "events": timeline(&rows) }));
                }
                if let Some(id) = rest.strip_suffix("/state") {
                    let id: uuid::Uuid = id.parse().ok()?;
                    return traces.as_ref()?.state_at(&id.to_string(), arg("seq")?.parse().ok()?).ok().flatten();
                }
                let id: uuid::Uuid = rest.parse().ok()?;
                let record = history.get(id)?;
                let mut s = stats(Some(&id.to_string()));
                s["record"] = serde_json::to_value(&record).ok()?;
                s["events"] = events(&id.to_string(), 0)["events"].take();
                // The whole call's recording, when there is one.
                let recorded = traces.as_ref().is_some_and(|t| t.audio_dir().join(id.to_string()).join("call.wav").is_file());
                s["recording"] = recorded.then(|| format!("/audio/{id}/call.wav")).into();
                Some(s)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: i64, event: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "t_ms": t, "event": event })
    }

    #[test]
    fn timeline_turns_frames_into_spans() {
        let speech = |t, on| row(t, serde_json::json!({ "type": "vad_frame", "data": { "is_speech": on, "rms": 0.1 } }));
        let rows = vec![
            speech(0, false),
            speech(100, true),
            speech(120, true),
            speech(140, true),
            row(150, serde_json::json!({ "type": "user_hearing", "data": "hel" })),
            row(170, serde_json::json!({ "type": "user_hearing", "data": "hello" })),
            speech(1_000, true), // a new span: more than 300 ms after the last
            row(1_100, serde_json::json!({ "type": "user_transcript", "data": "hello" })),
            row(1_200, serde_json::json!({ "type": "playback_queued", "data": { "bytes": 640, "total_so_far": 640, "level": 0.1 } })),
        ];
        let got: Vec<(i64, String)> = timeline(&rows).iter().map(|e| (e["t"].as_i64().unwrap(), e["type"].as_str().unwrap().to_string())).collect();
        let want = [(100, "vad_segment"), (150, "user_hearing"), (170, "user_hearing"), (1_000, "vad_segment"), (1_100, "user_transcript"), (1_200, "playback_segment")];
        assert_eq!(got, want.map(|(t, k)| (t, k.to_string())));
        assert_eq!(timeline(&rows)[0]["data"]["end"], 160, "the first span ends a frame after its last frame");
    }

    #[test]
    fn speech_goes_where_its_audio_is() {
        // The mic started at 50 ms; the VAD decided on audio at 100 ms only at 600 ms.
        let rows = vec![
            row(50, serde_json::json!({ "type": "mic_started", "data": null })),
            row(600, serde_json::json!({ "type": "vad_frame", "data": { "is_speech": true, "rms": 0.1, "audio_ms": 50 } })),
            row(620, serde_json::json!({ "type": "vad_frame", "data": { "is_speech": true, "rms": 0.1, "audio_ms": 70 } })),
        ];
        let t = timeline(&rows);
        assert_eq!((t[0]["t"].as_i64(), t[0]["data"]["end"].as_i64(), t[0]["data"]["lag"].as_i64()), (Some(100), Some(140), Some(500)), "speech at its audio, decided 500 ms later");
    }
}
