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

use crate::backbone::{Backbone, Cmd, Update};
use crate::session_runtime::AudioSource;

/// How often usage is re-read and, if it changed, published.
const USAGE_EVERY: Duration = Duration::from_secs(2);

/// `{"call": {task: usage}, "total": {task: usage}}` (off the async threads).
async fn usage(traces: Arc<Store>, call: Option<String>) -> Option<serde_json::Value> {
    tokio::task::spawn_blocking(move || {
        let call_usage = match &call {
            Some(id) => traces.usage(Some(id)).ok()?,
            None => Default::default(),
        };
        let total = traces.usage(None).ok()?;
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
    server.serve_api(api(traces.clone(), backbone.live.clone()));
    // The web app learns the enrolled voice (not its file path) and its fillers,
    // and VESPER's own voice and the fillers it says (from the config).
    let hello = backbone.hello().await?;
    let agent = serde_json::json!({ "provider": hello.config.tts.provider, "model": hello.config.tts.model, "voice": hello.config.tts.voice, "fillers": hello.config.judge.fillers });
    let voice_json = move |v: &vesper_link::local::Voice| serde_json::json!({ "enrolled": v.enrolled, "seconds": v.seconds, "agent": agent });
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
        loop {
            tokio::select! {
                _ = every.tick(), if traces.is_some() => {
                    let call = live.borrow().as_ref().map(|c| c.call_id.to_string());
                    if let Some(usage) = usage(traces.clone().expect("guarded"), call).await {
                        if usage != last {
                            server.usage(usage.clone());
                            last = usage;
                        }
                    }
                }
                r = live.changed() => {
                    if r.is_err() { return }
                    match live.borrow_and_update().clone() {
                        Some(call) => {
                            let audio = (call.origin == Origin::Remote).then_some(Rates { input_rate: call.rates.0, output_rate: call.rates.1 });
                            server.attach(call.observer, call.director, audio);
                        }
                        None => server.detach(),
                    }
                }
                u = updates.recv() => match u {
                    Ok(Update::Failed(message)) | Ok(Update::Ended { reason: Some(message), .. }) => server.notice(message),
                    Ok(Update::Voice(v)) => {
                        voice = voice_json(&v);
                        publish(&server, &voice, &fillers.borrow());
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                Ok(()) = fillers.changed() => publish(&server, &voice, &fillers.borrow_and_update()),
                Some(req) = requests.recv() => match req {
                    Request::StartCall { audio } => backbone.send(Cmd::StartCall(Origin::Remote, AudioSource::Browser { mic: audio.mic, speaker: audio.speaker })),
                    Request::EndCall => backbone.send(Cmd::EndCall),
                    Request::Enroll { pcm } => enroll(&backbone, |tx| Cmd::Enroll(pcm, tx)),
                    Request::ForgetVoice => enroll(&backbone, Cmd::ForgetVoice),
                    Request::AddFiller { text } => backbone.send(Cmd::AddFiller(text)),
                    Request::RemoveFiller { id } => backbone.send(Cmd::RemoveFiller(id)),
                },
            }
        }
    });
    Ok(Some((addr, task)))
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

/// `GET /api/calls`: past calls (newest first) with all-time latency and
/// usage. `/api/calls/<id>`: one call's record (transcript), latency, usage
/// and its events in plain words (`?all=1`: the quiet ones too).
/// `/api/calls/<id>/state?seq=N`: the call's whole state right after event N.
/// `/api/calls/<id>/timeline`: its events as `{t, type, data}` for the
/// pipeline timeline (without the per-frame ones the recording shows).
/// `/api/calls/live`: the live call's latency and usage;
/// `/api/calls/live/events?after=N`: its events after N, in plain words.
fn api(traces: Option<Arc<Store>>, live: tokio::sync::watch::Receiver<Option<crate::backbone::Live>>) -> vesper_observe::Api {
    let log = crate::event_log::EventLog::new().map_err(|e| tracing::warn!(target: "vesperd", "no event log templates: {e:#}")).ok();
    Arc::new(move |full: &str| {
        let (path, query) = full.split_once('?').unwrap_or((full, ""));
        let arg = |key: &str| query.split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('=')).map(str::to_string);
        let all = arg("all").is_some_and(|v| v == "1");
        let stats = |call: Option<&str>| match &traces {
            Some(t) => serde_json::json!({ "latency": t.latency(call).ok(), "usage": t.usage(call).ok() }),
            None => serde_json::json!({ "latency": null, "usage": null }),
        };
        // Call `id`'s events after `after`, in plain words (the quiet ones with `all`).
        let events = |id: &str, after: u64| -> serde_json::Value {
            let (Some(t), Some(log)) = (&traces, &log) else { return serde_json::json!({ "events": [], "last": after }) };
            let rows = t.events(id, after).unwrap_or_default();
            let before = if after == 0 { serde_json::Value::Null } else { t.state_at(id, after).ok().flatten().unwrap_or_default() };
            let last = rows.last().and_then(|r| r["seq"].as_u64()).unwrap_or(after);
            let shown: Vec<serde_json::Value> = log.render(&rows, before).into_iter().filter(|r| all || r["quiet"] != true).collect();
            serde_json::json!({ "events": shown, "last": last })
        };
        let live_id = || live.borrow().as_ref().map(|c| c.call_id.to_string());
        let history = vesper_link::HistoryStore::open_default().ok()?;
        match path.strip_prefix("/api/calls")?.trim_end_matches('/') {
            "" => {
                let calls: Vec<serde_json::Value> = history
                    .list()
                    .ok()?
                    .iter()
                    .map(|r| {
                        let first = r.transcript.iter().find(|e| matches!(e.speaker, vesper_link::history::Speaker::User)).map(|e| e.text.chars().take(80).collect::<String>());
                        let turns = r.transcript.iter().filter(|e| matches!(e.speaker, vesper_link::history::Speaker::User)).count();
                        serde_json::json!({ "id": r.id, "started_at": r.started_at, "ended_at": r.ended_at, "secs": r.duration_secs(), "preview": first, "turns": turns })
                    })
                    .collect();
                let mut all = stats(None);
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
                    const SHOWN_BY_THE_RECORDING: [&str; 5] = ["vad_frame", "playback_queued", "assistant_token", "user_hearing", "llm_token_count"];
                    let rows = traces.as_ref()?.events(&id.to_string(), 0).ok()?;
                    let events: Vec<serde_json::Value> = rows
                        .iter()
                        .filter(|r| !SHOWN_BY_THE_RECORDING.contains(&r["event"]["type"].as_str().unwrap_or_default()))
                        .map(|r| serde_json::json!({ "t": r["t_ms"], "type": r["event"]["type"], "data": r["event"]["data"] }))
                        .collect();
                    return Some(serde_json::json!({ "events": events }));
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
