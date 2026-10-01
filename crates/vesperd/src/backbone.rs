//! The backbone: one actor that owns the config, the call history and the one
//! live call. The doors — [`crate::local`] (the TUI) and [`crate::remote`]
//! (the web app) — only translate their protocol into [`Cmd`]s, and
//! [`Update`]s plus the [`Live`] call back into their protocol.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{info, warn};
use uuid::Uuid;
use vesper::trace::Tracer;
use vesper::{Director, Observer, SessionEvent};
use vesper_link::local::Origin;
use vesper_link::{route, AppConfig, CallRecord, HistoryStore};

use crate::audio::Meter;
use crate::session_runtime::{self, AudioSource, SessionHandle};

pub enum Cmd {
    Hello(oneshot::Sender<Hello>),
    SaveConfig(Box<AppConfig>, oneshot::Sender<Result<(), String>>),
    DeleteHistory(Uuid),
    StartCall(Origin, AudioSource),
    /// End the live call, or cancel one that is still starting.
    EndCall,
    /// End any call gracefully, then stop.
    Shutdown(oneshot::Sender<()>),
}

/// What a client gets on connect.
pub struct Hello {
    pub config: AppConfig,
    pub config_error: Option<String>,
    /// Newest first.
    pub history: Vec<CallRecord>,
}

#[derive(Debug, Clone)]
pub enum Update {
    Starting(Origin),
    /// A call could not start (a live call, if any, is unaffected).
    Failed(String),
    /// The call ended, or its start was cancelled (`record: None`).
    Ended { reason: Option<String>, record: Option<CallRecord> },
}

/// The live call, as the doors see it.
#[derive(Clone)]
pub struct Live {
    pub origin: Origin,
    pub observer: Observer,
    pub director: Director,
    pub judge_armed: bool,
    /// Session PCM rates: (input, output).
    pub rates: (u32, u32),
    pub meter: Meter,
    /// The transcript so far.
    pub record: Arc<Mutex<CallRecord>>,
    /// The call's id (its history record and its provider traces share it).
    pub call_id: Uuid,
}

/// A handle on the backbone (cheap to clone).
#[derive(Clone)]
pub struct Backbone {
    cmds: mpsc::UnboundedSender<Cmd>,
    pub updates: broadcast::Sender<Update>,
    pub live: watch::Receiver<Option<Live>>,
}

impl Backbone {
    /// Load the config at `path` (defaults if it fails, and never save over it)
    /// and the history, and start the actor. `traces`: where every provider
    /// call of every call is recorded (`None`: nowhere).
    pub fn spawn(path: PathBuf, traces: Option<Arc<vesper_trace::Store>>) -> Self {
        let (config, config_error) = match AppConfig::load(&path) {
            Ok(c) => (c, None),
            Err(e) => {
                warn!(target: "vesperd", "config {} did not load: {e:#}", path.display());
                (AppConfig::default(), Some(format!("{} did not load: {e:#}", path.display())))
            }
        };
        let store = HistoryStore::open_default().map_err(|e| warn!(target: "vesperd", "no call history: {e:#}")).ok();
        let history = store.as_ref().and_then(|s| s.list().ok()).unwrap_or_default();
        let (cmds, rx) = mpsc::unbounded_channel();
        let (updates, _) = broadcast::channel(64);
        let (live_tx, live) = watch::channel(None);
        let actor = Actor { path, config, config_error, store, history, traces, updates: updates.clone(), live: live_tx, starting: None, call: None };
        tokio::spawn(actor.run(rx));
        Self { cmds, updates, live }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    pub async fn hello(&self) -> anyhow::Result<Hello> {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::Hello(tx));
        Ok(rx.await?)
    }

    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::Shutdown(tx));
        let _ = rx.await;
    }
}

struct Starting {
    origin: Origin,
    rx: oneshot::Receiver<anyhow::Result<SessionHandle>>,
    cancelled: bool,
    call_id: Uuid,
    tracer: Tracer,
}

struct Running {
    handle: SessionHandle,
    record: Arc<Mutex<CallRecord>>,
    tracer: Tracer,
}

struct Actor {
    path: PathBuf,
    config: AppConfig,
    config_error: Option<String>,
    store: Option<HistoryStore>,
    history: Vec<CallRecord>,
    traces: Option<Arc<vesper_trace::Store>>,
    updates: broadcast::Sender<Update>,
    live: watch::Sender<Option<Live>>,
    starting: Option<Starting>,
    call: Option<Running>,
}

impl Actor {
    async fn run(mut self, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        loop {
            tokio::select! {
                cmd = cmds.recv() => match cmd {
                    Some(Cmd::Shutdown(done)) => {
                        if let Some(run) = self.finish(Some("vesperd stopped".into())) {
                            run.handle.end().await;
                        }
                        let _ = done.send(());
                        return;
                    }
                    Some(cmd) => self.on_cmd(cmd),
                    None => return,
                },
                built = starting(self.starting.as_mut()) => self.on_built(built),
                next = next(self.call.as_mut()) => match next {
                    Some(ev) => self.on_event(ev),
                    None => self.end(Some("The browser hung up".into())),
                },
            }
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Hello(tx) => {
                let _ = tx.send(Hello { config: self.config.clone(), config_error: self.config_error.clone(), history: self.history.clone() });
            }
            Cmd::SaveConfig(config, tx) => {
                let result = match &self.config_error {
                    Some(e) => Err(format!("not saving over a config that did not load — {e}")),
                    None => config.save(&self.path).map(|()| self.config = *config).map_err(|e| format!("could not save config: {e:#}")),
                };
                let _ = tx.send(result);
            }
            Cmd::DeleteHistory(id) => {
                self.history.retain(|r| r.id != id);
                if let Some(store) = &self.store {
                    if let Err(e) = store.delete(id) {
                        warn!(target: "vesperd", "could not delete call {id}: {e:#}");
                    }
                }
            }
            Cmd::StartCall(origin, audio) => self.start(origin, audio),
            Cmd::EndCall => self.end(None),
            Cmd::Shutdown(_) => unreachable!("handled in run"),
        }
    }

    fn start(&mut self, origin: Origin, audio: AudioSource) {
        if self.call.is_some() || self.starting.is_some() {
            return self.update(Update::Failed("A call is already running".into()));
        }
        if let Err(e) = self.config.validate() {
            return self.update(Update::Failed(format!("Cannot start call: {e:#}")));
        }
        let cfg = self.config.clone();
        let call_id = Uuid::new_v4();
        let tracer = self.traces.as_ref().map_or_else(Tracer::off, |t| Tracer::new(t.sink(), &call_id.to_string()));
        tracer.call_started(match origin {
            Origin::Local => "local",
            Origin::Remote => "remote",
        });
        let (tx, rx) = oneshot::channel();
        // Loading backends and opening devices block: keep them off the actor.
        let rt = tokio::runtime::Handle::current();
        let session_tracer = tracer.clone();
        tokio::task::spawn_blocking(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rt.block_on(session_runtime::build_session(&cfg, audio, session_tracer))));
            let result = outcome.unwrap_or_else(|p| {
                let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "non-string panic".into());
                Err(anyhow::anyhow!("panic during backend init: {msg}"))
            });
            let _ = tx.send(result);
        });
        info!(target: "vesperd", ?origin, "📞 starting a call");
        self.starting = Some(Starting { origin, rx, cancelled: false, call_id, tracer });
        self.update(Update::Starting(origin));
    }

    fn on_built(&mut self, result: anyhow::Result<SessionHandle>) {
        let Some(Starting { origin, cancelled, call_id, tracer, .. }) = self.starting.take() else { return };
        let handle = match result {
            Ok(handle) if cancelled => {
                tracer.call_ended();
                tokio::spawn(handle.end());
                return;
            }
            Ok(handle) => handle,
            Err(_) if cancelled => return tracer.call_ended(),
            Err(e) => {
                tracer.call_ended();
                return self.update(Update::Failed(format!("Cannot start call: {e:#}")));
            }
        };
        let c = &self.config;
        let record = Arc::new(Mutex::new(CallRecord::with_id(
            call_id,
            route(&c.stt.provider, &c.stt.model),
            route(&c.tts.provider, &c.tts.model),
            route(&c.llm.provider, &c.llm.model),
            c.vad.backend.clone(),
        )));
        let live = Live {
            origin,
            observer: handle.observer.clone(),
            director: handle.director.clone(),
            judge_armed: handle.judge_armed,
            rates: handle.rates,
            meter: handle.meter(),
            record: record.clone(),
            call_id,
        };
        info!(target: "vesperd", ?origin, %call_id, "📞 call live");
        self.call = Some(Running { handle, record, tracer });
        self.live.send_replace(Some(live));
    }

    fn on_event(&mut self, ev: SessionEvent) {
        let Some(run) = &self.call else { return };
        run.handle.flush_on(&ev);
        run.record.lock().unwrap_or_else(|p| p.into_inner()).apply(&ev);
        if let SessionEvent::Fatal(e) = ev {
            self.end(Some(format!("Call ended: {e}")));
        }
    }

    fn end(&mut self, reason: Option<String>) {
        if let Some(run) = self.finish(reason) {
            tokio::spawn(run.handle.end()); // graceful teardown off the actor
        }
    }

    /// Stop the call (or cancel its start), save it and tell everyone; the
    /// caller tears the session down.
    fn finish(&mut self, reason: Option<String>) -> Option<Running> {
        if let Some(s) = &mut self.starting {
            if !s.cancelled {
                s.cancelled = true;
                self.update(Update::Ended { reason: Some(reason.unwrap_or_else(|| "Call start cancelled".into())), record: None });
            }
            return None;
        }
        let run = self.call.take()?;
        run.tracer.call_ended();
        self.live.send_replace(None);
        let mut rec = run.record.lock().unwrap_or_else(|p| p.into_inner()).clone();
        rec.ended_at = Some(chrono::Utc::now());
        let saved = (!rec.transcript.is_empty()).then(|| {
            self.history.insert(0, rec.clone());
            if let Some(store) = self.store.clone() {
                let rec = rec.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = store.save(&rec) {
                        warn!(target: "vesperd", "could not save history: {e:#}");
                    }
                });
            }
            rec
        });
        info!(target: "vesperd", ?reason, "📴 call ended");
        self.update(Update::Ended { reason, record: saved });
        Some(run)
    }

    fn update(&self, u: Update) {
        let _ = self.updates.send(u);
    }
}

async fn starting(s: Option<&mut Starting>) -> anyhow::Result<SessionHandle> {
    match s {
        Some(s) => (&mut s.rx).await.unwrap_or_else(|_| Err(anyhow::anyhow!("session build task died"))),
        None => std::future::pending().await,
    }
}

async fn next(run: Option<&mut Running>) -> Option<SessionEvent> {
    match run {
        Some(run) => run.handle.next().await,
        None => std::future::pending().await,
    }
}
