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
    // The web app learns the enrolled voice (not its file path).
    let voice_json = |v: &vesper_link::local::Voice| serde_json::json!({ "enrolled": v.enrolled, "seconds": v.seconds });
    server.voice(voice_json(&backbone.hello().await?.voice));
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
                    Ok(Update::Voice(voice)) => server.voice(voice_json(&voice)),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                Some(req) = requests.recv() => match req {
                    Request::StartCall { audio } => backbone.send(Cmd::StartCall(Origin::Remote, AudioSource::Browser { mic: audio.mic, speaker: audio.speaker })),
                    Request::EndCall => backbone.send(Cmd::EndCall),
                    Request::Enroll { pcm } => enroll(&backbone, |tx| Cmd::Enroll(pcm, tx)),
                    Request::ForgetVoice => enroll(&backbone, Cmd::ForgetVoice),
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
