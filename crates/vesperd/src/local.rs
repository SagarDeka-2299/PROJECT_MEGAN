//! The local door: the TUI over a Unix socket, speaking
//! [`vesper_link::local`] (NDJSON). The socket is `0600`: only this user.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, oneshot, watch};
use tracing::info;
use vesper::{Snapshot, Stamped};
use vesper_link::local::{line, FromDaemon, Origin, ToDaemon};

use crate::backbone::{Backbone, CallOptions, Cmd, Live, Update, Which};
use crate::session_runtime::AudioSource;

/// Snapshot + levels rate (the TUI redraws at ~30 fps).
const TICK: Duration = Duration::from_millis(33);

/// The bound socket; removed on drop.
pub struct Door {
    path: PathBuf,
    accept: tokio::task::JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.accept.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Listen on [`vesper_link::local::socket_path`]. `remote`: the remote
/// door's address, shown in the TUI.
pub async fn open(backbone: &Backbone, remote: Option<String>) -> anyhow::Result<Door> {
    let path = vesper_link::local::socket_path();
    if path.exists() {
        // A live socket is another vesperd; a dead one is left over from a crash.
        anyhow::ensure!(UnixStream::connect(&path).await.is_err(), "another vesperd is already running ({})", path.display());
        std::fs::remove_file(&path).with_context(|| format!("removing stale {}", path.display()))?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    info!(target: "vesperd", path = %path.display(), "🖥  local door open (TUI)");
    let backbone = backbone.clone();
    let accept = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (backbone, remote) = (backbone.clone(), remote.clone());
            tokio::spawn(async move {
                if let Err(e) = client(stream, backbone, remote).await {
                    info!(target: "vesperd", "TUI left: {e:#}");
                }
            });
        }
    });
    Ok(Door { path, accept })
}

/// The live call's feeds, for one client.
struct Watching {
    live: Live,
    events: broadcast::Receiver<Stamped>,
    snapshot: watch::Receiver<Snapshot>,
}

async fn client(stream: UnixStream, backbone: Backbone, remote: Option<String>) -> anyhow::Result<()> {
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd).lines();
    let mut updates = backbone.updates.subscribe();
    let mut live = backbone.live.clone();
    let hello = backbone.hello().await?;
    send(&mut wr, &FromDaemon::Hello { config: Box::new(hello.config), config_error: hello.config_error, history: hello.history, remote, voice: hello.voice }).await?;

    let mut watching: Option<Watching> = None;
    live.mark_changed(); // announce a call that is already live
    let mut tick = tokio::time::interval(TICK);
    loop {
        tokio::select! {
            r = live.changed() => {
                r?;
                // The call on this machine, else the oldest.
                let calls = live.borrow_and_update().clone();
                let next = calls.iter().find(|c| c.origin == Origin::Local).or(calls.first()).cloned();
                if next.as_ref().map(|c| c.call_id) == watching.as_ref().map(|w| w.live.call_id) {
                    continue;
                }
                watching = next.map(|live| Watching { events: live.observer.events(), snapshot: live.observer.snapshot(), live });
                if let Some(w) = &watching {
                    let record = w.live.record.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    send(&mut wr, &FromDaemon::CallStarted { origin: w.live.origin, judge_armed: w.live.judge_armed, t_ms: w.live.observer.now_ms(), record: Box::new(record) }).await?;
                    let snapshot = w.snapshot.borrow().clone();
                    send(&mut wr, &FromDaemon::Snapshot { snapshot: Box::new(snapshot) }).await?;
                }
            }
            u = updates.recv() => match u {
                Ok(Update::Starting(origin)) => send(&mut wr, &FromDaemon::CallStarting { origin }).await?,
                Ok(Update::Failed(message)) => send(&mut wr, &FromDaemon::Error { message }).await?,
                Ok(Update::Ended { reason, record }) => send(&mut wr, &FromDaemon::CallEnded { reason, record }).await?,
                Ok(Update::Settings(_)) => {} // the web app's
                Ok(Update::Voice(voice)) => send(&mut wr, &FromDaemon::Voice { voice }).await?,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            Some(ev) = event(watching.as_mut()) => send(&mut wr, &FromDaemon::Event(ev)).await?,
            _ = tick.tick() => if let Some(w) = &mut watching {
                let levels = (w.live.meter)();
                send(&mut wr, &FromDaemon::Levels { mic: levels.mic, speaker: levels.speaker }).await?;
                if w.snapshot.has_changed().unwrap_or(false) {
                    let snapshot = w.snapshot.borrow_and_update().clone();
                    send(&mut wr, &FromDaemon::Snapshot { snapshot: Box::new(snapshot) }).await?;
                }
            },
            l = lines.next_line() => match l? {
                None => return Ok(()),
                Some(l) => match serde_json::from_str::<ToDaemon>(&l) {
                    Ok(cmd) => command(&backbone, &mut wr, cmd).await?,
                    Err(e) => send(&mut wr, &FromDaemon::Error { message: format!("bad command: {e}") }).await?,
                },
            },
        }
    }
}

async fn command(backbone: &Backbone, wr: &mut OwnedWriteHalf, cmd: ToDaemon) -> anyhow::Result<()> {
    match cmd {
        ToDaemon::SaveConfig { config } => {
            let (tx, rx) = oneshot::channel();
            backbone.send(Cmd::SaveConfig(config, tx));
            match rx.await? {
                Ok(()) => send(wr, &FromDaemon::ConfigSaved).await?,
                Err(message) => send(wr, &FromDaemon::Error { message }).await?,
            }
        }
        ToDaemon::DeleteHistory { id } => backbone.send(Cmd::DeleteHistory(id)),
        ToDaemon::StartCall => backbone.send(Cmd::StartCall(Origin::Local, AudioSource::Device, CallOptions { channel: "local".into(), ..Default::default() })),
        ToDaemon::EndCall => backbone.send(Cmd::EndCall(Which::Local)),
        // The result reaches every TUI as an update; only a failure is answered here.
        ToDaemon::EnrollVoice { seconds } => {
            let (tx, rx) = oneshot::channel();
            backbone.send(Cmd::EnrollFromMic(seconds.clamp(8, 30), tx));
            if let Err(message) = rx.await? {
                send(wr, &FromDaemon::Error { message }).await?;
            }
        }
        ToDaemon::ForgetVoice => {
            let (tx, rx) = oneshot::channel();
            backbone.send(Cmd::ForgetVoice(tx));
            if let Err(message) = rx.await? {
                send(wr, &FromDaemon::Error { message }).await?;
            }
        }
    }
    Ok(())
}

async fn event(w: Option<&mut Watching>) -> Option<Stamped> {
    let Some(w) = w else { return std::future::pending().await };
    loop {
        match w.events.recv().await {
            Ok(ev) => return Some(ev),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
        }
    }
}

async fn send(wr: &mut OwnedWriteHalf, msg: &FromDaemon) -> anyhow::Result<()> {
    Ok(wr.write_all(&line(msg)).await?)
}
