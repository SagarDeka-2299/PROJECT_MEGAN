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
use vesper_link::local::{Origin, Voice};
use vesper_link::{route, AppConfig, CallRecord, HistoryStore};

use crate::audio::Meter;
use crate::session_runtime::{self, AudioSource, SessionExtras, SessionHandle};

/// How a call is started, beyond the config.
#[derive(Debug, Clone, Default)]
pub struct CallOptions {
    /// The call flow it follows, by name (none: an open conversation).
    pub flow: Option<String>,
    /// How its audio travels: `local`, `browser`, `webrtc`, `phone`.
    pub channel: String,
    /// A phone call's direction: `inbound` or `outbound`.
    pub direction: String,
    /// The other party (a phone number).
    pub peer: Option<String>,
    /// Added to the session instruction for this call (an agent's task).
    pub instructions: Option<String>,
    /// Said as soon as the call is live.
    pub greeting: Option<String>,
    /// Who asked for it, when not a person at the web app.
    pub requested_by: Option<String>,
    /// The call ends after this long (on top of the hourly limit).
    pub max_duration: Option<std::time::Duration>,
    /// Lets whoever started the call find it among the live ones.
    pub tag: Option<String>,
}

/// What the backbone hands to the background jobs, and reads the playbook from.
#[derive(Clone)]
pub struct Learn {
    pub jobs: vesper_jobs::JobQueue,
    pub insight: Arc<vesper_insight::Store>,
}

pub enum Cmd {
    Hello(oneshot::Sender<Hello>),
    SaveConfig(Box<AppConfig>, oneshot::Sender<Result<(), String>>),
    /// The web app's settings (see [`AppConfig::settings`]), for the next call.
    SaveSettings(serde_json::Value),
    DeleteHistory(Uuid),
    StartCall(Origin, AudioSource, CallOptions),
    /// End the live call, or cancel one that is still starting.
    EndCall,
    /// End any call gracefully, then stop.
    Shutdown(oneshot::Sender<()>),
    /// Enroll the user's voice from this recording (mono, input rate).
    Enroll(Vec<f32>, Reply),
    /// Record `seconds` on this machine's mic, then enroll it.
    EnrollFromMic(u32, Reply),
    ForgetVoice(Reply),
    /// The voiceprint work finished (the actor's own follow-up).
    Enrolled(anyhow::Result<(PathBuf, f32)>, Reply),
    /// Speak this in the user's cloned voice and keep it as a filler.
    AddFiller(String),
    RemoveFiller(u64),
    /// The fillers changed (a background job finished): read them again.
    RefreshFillers,
}

/// How an enrollment went.
pub type Reply = oneshot::Sender<Result<Voice, String>>;

/// What a client gets on connect.
pub struct Hello {
    pub config: AppConfig,
    pub config_error: Option<String>,
    /// Newest first.
    pub history: Vec<CallRecord>,
    pub voice: Voice,
}

#[derive(Debug, Clone)]
pub enum Update {
    Starting(Origin),
    /// A call could not start (a live call, if any, is unaffected).
    Failed(String),
    /// The call ended, or its start was cancelled (`record: None`).
    Ended { reason: Option<String>, record: Option<Box<CallRecord>> },
    /// The enrolled voice changed.
    Voice(Voice),
    /// The web app's settings were saved.
    Settings(Box<AppConfig>),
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
    /// How its audio travels: `local`, `browser`, `webrtc`, `phone`.
    pub channel: String,
    /// The other party (a phone number).
    pub peer: Option<String>,
    /// The tag it was started with (see [`CallOptions::tag`]).
    pub tag: Option<String>,
}

/// A handle on the backbone (cheap to clone).
#[derive(Clone)]
pub struct Backbone {
    cmds: mpsc::UnboundedSender<Cmd>,
    pub updates: broadcast::Sender<Update>,
    pub live: watch::Receiver<Option<Live>>,
    /// The user's fillers (see [`crate::fillers::list`]).
    pub fillers: watch::Receiver<serde_json::Value>,
    /// The config in use (it changes when settings are saved).
    pub config: watch::Receiver<Arc<AppConfig>>,
}

impl Backbone {
    /// Load the config at `path` (defaults if it fails, and never save over it)
    /// and the history, and start the actor. `traces`: where every provider
    /// call of every call is recorded (`None`: nowhere).
    /// `vectors`: the vector store every call shares.
    pub fn spawn(path: PathBuf, traces: Option<Arc<vesper_trace::Store>>, vectors: Option<Arc<vesper_store::Store>>, learn: Option<Learn>) -> Self {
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
        let (fillers_tx, fillers) = watch::channel(serde_json::json!([]));
        let (config_tx, config_rx) = watch::channel(Arc::new(config.clone()));
        refresh_fillers(&vectors, &fillers_tx);
        // An enrolled voice whose bank has no presets yet (enrolled before fillers existed).
        if let Some(v) = &vectors {
            if !config.vad.voiceprint.trim().is_empty() && config_error.is_none() {
                presets(config.clone(), v.clone(), true, fillers_tx.clone(), learn.as_ref());
            }
        }
        let actor = Actor { path, config, config_error, config_tx, store, history, traces, vectors, learn, fillers: fillers_tx, updates: updates.clone(), live: live_tx, starting: None, call: None, me: cmds.clone() };
        tokio::spawn(actor.run(rx));
        Self { cmds, updates, live, fillers, config: config_rx }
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
    /// When the call must end (`[limits] call_minutes_per_hour`).
    deadline: Option<tokio::time::Instant>,
    rx: oneshot::Receiver<anyhow::Result<SessionHandle>>,
    cancelled: bool,
    call_id: Uuid,
    tracer: Tracer,
    flow: Option<vesper::conversation::ConversationDef>,
    options: CallOptions,
}

struct Running {
    handle: SessionHandle,
    deadline: Option<tokio::time::Instant>,
    record: Arc<Mutex<CallRecord>>,
    tracer: Tracer,
    /// The call's clock, its events so far (each is traced, in order), and
    /// the state after the last one (JSON, what the next diff is against).
    started: std::time::Instant,
    events: u64,
    state: serde_json::Value,
}

struct Actor {
    path: PathBuf,
    config: AppConfig,
    config_error: Option<String>,
    /// Everyone else's view of `config`.
    config_tx: watch::Sender<Arc<AppConfig>>,
    learn: Option<Learn>,
    store: Option<HistoryStore>,
    history: Vec<CallRecord>,
    traces: Option<Arc<vesper_trace::Store>>,
    vectors: Option<Arc<vesper_store::Store>>,
    fillers: watch::Sender<serde_json::Value>,
    updates: broadcast::Sender<Update>,
    live: watch::Sender<Option<Live>>,
    starting: Option<Starting>,
    call: Option<Running>,
    /// For the actor's own follow-ups (blocking work reports back here).
    me: mpsc::UnboundedSender<Cmd>,
}

/// Speak the preset fillers in the user's cloned voice, in the background
/// (`only_if_missing`: unless the bank has them already).
fn presets(config: AppConfig, vectors: Arc<vesper_store::Store>, only_if_missing: bool, list: watch::Sender<serde_json::Value>, learn: Option<&Learn>) {
    // Durable when there is a queue: a restart mid-way picks it up again.
    if let Some(l) = learn {
        let voice = config.vad.voiceprint.trim().to_string();
        let stamp = std::fs::metadata(vesper::model_path::expand_tilde(&voice)).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let key = format!("{voice}@{stamp}");
        if let Err(e) = crate::learn::enqueue_fresh(&l.jobs, crate::learn::FILLER_PRESETS, &key, serde_json::json!({ "only_if_missing": only_if_missing })) {
            warn!(target: "vesperd", "preset fillers not queued: {e:#}");
        }
        return;
    }
    tokio::spawn(async move {
        let store = vectors.scoped(crate::factory::USER);
        if only_if_missing && crate::fillers::has_presets(&store).await {
            return;
        }
        if let Err(e) = crate::fillers::make_presets(&config, store).await {
            warn!(target: "vesperd", "preset fillers not made: {e:#}");
        }
        refresh_fillers(&Some(vectors), &list);
    });
}

/// Re-read the user's fillers into `list` (in the background).
fn refresh_fillers(vectors: &Option<Arc<vesper_store::Store>>, list: &watch::Sender<serde_json::Value>) {
    let (Some(vectors), list) = (vectors.clone(), list.clone()) else { return };
    tokio::spawn(async move {
        match crate::fillers::list(&vectors.scoped(crate::factory::USER)).await {
            Ok(fillers) => drop(list.send_replace(fillers)),
            Err(e) => warn!(target: "vesperd", "could not list the fillers: {e:#}"),
        }
    });
}

/// Where enrollment keeps the recording and the voiceprint.
pub fn voice_dir() -> PathBuf {
    vesper_link::local::socket_path().parent().map(|p| p.join("voice")).unwrap_or_else(|| PathBuf::from("voice"))
}

/// The enrolled voice described by `[vad] voiceprint`.
fn voice_of(voiceprint: &str) -> Voice {
    let path = vesper::model_path::expand_tilde(voiceprint.trim());
    if voiceprint.trim().is_empty() || !path.is_file() {
        return Voice::default();
    }
    let seconds = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v["seconds"].as_f64()).unwrap_or(0.0) as f32;
    Voice { enrolled: true, seconds, voiceprint: voiceprint.trim().to_string() }
}

impl Actor {
    async fn run(mut self, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        loop {
            let deadline = self.call.as_ref().and_then(|c| c.deadline);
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
                () = until(deadline) => {
                    let minutes = self.config.limits.call_minutes_per_hour;
                    info!(target: "vesperd", minutes, "⏱ call time for this hour used up");
                    self.end(Some(format!("That was your {} for this hour.", call_minutes(minutes))));
                }
            }
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Hello(tx) => {
                let _ = tx.send(Hello { config: self.config.clone(), config_error: self.config_error.clone(), history: self.history.clone(), voice: voice_of(&self.config.vad.voiceprint) });
            }
            Cmd::SaveConfig(config, tx) => {
                let result = match &self.config_error {
                    Some(e) => Err(format!("not saving over a config that did not load — {e}")),
                    None => config.save(&self.path).map(|()| {
                        self.config = *config;
                        self.config_tx.send_replace(Arc::new(self.config.clone()));
                    }).map_err(|e| format!("could not save config: {e:#}")),
                };
                let _ = tx.send(result);
            }
            Cmd::SaveSettings(settings) => {
                let saved = self.config.with_settings(&settings).map_err(|e| format!("{e:#}")).and_then(|c| self.save(c));
                self.update(match saved {
                    Ok(_) => Update::Settings(Box::new(self.config.clone())),
                    Err(e) => Update::Failed(format!("Settings not saved: {e}")),
                });
            }
            Cmd::DeleteHistory(id) => {
                self.history.retain(|r| r.id != id);
                if let Some(store) = &self.store {
                    if let Err(e) = store.delete(id) {
                        warn!(target: "vesperd", "could not delete call {id}: {e:#}");
                    }
                }
            }
            Cmd::StartCall(origin, audio, options) => self.start(origin, audio, options),
            Cmd::RefreshFillers => refresh_fillers(&self.vectors, &self.fillers),
            Cmd::EndCall => self.end(None),
            Cmd::Shutdown(_) => unreachable!("handled in run"),
            Cmd::Enroll(pcm, reply) => self.enroll(pcm, reply),
            Cmd::AddFiller(text) => self.filler(Some(text), None),
            Cmd::RemoveFiller(id) => self.filler(None, Some(id)),
            Cmd::EnrollFromMic(seconds, reply) => {
                if self.call.is_some() || self.starting.is_some() {
                    let _ = reply.send(Err("End the call first: it is using the mic".into()));
                    return;
                }
                let (me, rates) = (self.me.clone(), (self.config.blueprint.input_sample_rate_hz, self.config.blueprint.output_sample_rate_hz));
                info!(target: "vesperd", seconds, "🎙️ recording the user's voice for enrollment");
                tokio::task::spawn_blocking(move || match crate::audio::record(seconds, rates.0, rates.1) {
                    Ok(pcm) => drop(me.send(Cmd::Enroll(pcm, reply))),
                    Err(e) => drop(reply.send(Err(format!("could not record: {e:#}")))),
                });
            }
            Cmd::Enrolled(result, reply) => {
                let result = result.map_err(|e| format!("{e:#}")).and_then(|(path, _)| {
                    let mut config = self.config.clone();
                    config.vad.voiceprint = path.display().to_string();
                    self.save(config)
                });
                if let Ok(voice) = &result {
                    info!(target: "vesperd", seconds = voice.seconds, "✅ voice enrolled — the voice gate is the VAD from the next call");
                    self.update(Update::Voice(voice.clone()));
                    if let Some(v) = &self.vectors {
                        presets(self.config.clone(), v.clone(), false, self.fillers.clone(), self.learn.as_ref()); // a new voice: new presets
                    }
                }
                let _ = reply.send(result);
            }
            Cmd::ForgetVoice(reply) => {
                let mut config = self.config.clone();
                config.vad.voiceprint.clear();
                let result = self.save(config);
                if result.is_ok() {
                    let _ = std::fs::remove_dir_all(voice_dir());
                    info!(target: "vesperd", "🗑 enrolled voice forgotten");
                    self.update(Update::Voice(Voice::default()));
                }
                let _ = reply.send(result);
            }
        }
    }

    /// The voiceprint from `pcm`, off the actor (models load per enrollment).
    fn enroll(&self, pcm: Vec<f32>, reply: Reply) {
        let me = self.me.clone();
        tokio::task::spawn_blocking(move || {
            let seconds = pcm.len() as f32 / 16_000.0;
            let result = vad_gate::voiceprint::Enroller::new().and_then(|mut e| e.voiceprint(&pcm)).and_then(|v| vad_gate::voiceprint::save(&voice_dir(), &pcm, &v)).map(|path| (path, seconds));
            let _ = me.send(Cmd::Enrolled(result, reply));
        });
    }

    /// Save `config` (unless the file did not load) and take it; the voice it describes.
    fn save(&mut self, config: AppConfig) -> Result<Voice, String> {
        if let Some(e) = &self.config_error {
            return Err(format!("not saving over a config that did not load — {e}"));
        }
        config.save(&self.path).map_err(|e| format!("could not save config: {e:#}"))?;
        self.config = config;
        self.config_tx.send_replace(Arc::new(self.config.clone()));
        Ok(voice_of(&self.config.vad.voiceprint))
    }

    fn start(&mut self, origin: Origin, audio: AudioSource, options: CallOptions) {
        let flow = options.flow.clone();
        if self.call.is_some() || self.starting.is_some() {
            return self.update(Update::Failed("A call is already running".into()));
        }
        if let Err(e) = self.config.validate() {
            return self.update(Update::Failed(format!("Cannot start call: {e:#}")));
        }
        let flow = match flow.as_deref().map(|name| (name, self.config.flow(name))) {
            None => None,
            Some((name, None)) => return self.update(Update::Failed(format!("Cannot start call: there is no call flow named `{name}`"))),
            Some((name, Some(def))) => match self.config.flow_ready(&def) {
                Ok(()) => Some(def),
                Err(e) => return self.update(Update::Failed(format!("Cannot start call: the flow `{name}` needs fixing: {e}"))),
            },
        };
        let deadline = match self.call_time_left() {
            Ok(left) => match (left, options.max_duration) {
                (Some(a), Some(b)) => Some(tokio::time::Instant::now() + a.min(b)),
                (a, b) => a.or(b).map(|left| tokio::time::Instant::now() + left),
            },
            Err(message) => return self.update(Update::Failed(message)),
        };
        let cfg = self.config.clone();
        let call_id = Uuid::new_v4();
        let tracer = self.traces.as_ref().map_or_else(Tracer::off, |t| Tracer::new(t.sink(), &call_id.to_string()));
        tracer.call_started(match origin {
            Origin::Local => "local",
            Origin::Remote => "remote",
            Origin::Phone => "phone",
        });
        let playbook_from = self.learn.as_ref().filter(|_| self.config.insight.playbook).map(|l| (l.insight.clone(), self.config.insight.max_notes as usize));
        let instructions = options.instructions.clone();
        let (tx, rx) = oneshot::channel();
        let followed = flow.clone();
        // Loading backends and opening devices block: keep them off the actor.
        let rt = tokio::runtime::Handle::current();
        let session_tracer = tracer.clone();
        let vectors = self.vectors.clone();
        // The whole call as one recording, next to its provider audio (served at /audio/<call>/call.wav).
        let recording = self.traces.is_some().then(|| vesper_link::local::socket_path().with_file_name("trace-audio").join(call_id.to_string()).join("call.wav"));
        tokio::task::spawn_blocking(move || {
            // What VESPER learned from earlier calls goes into this one's prompt.
            let playbook = playbook_from.and_then(|(store, max)| match store.playbook(max) {
                Ok(notes) => vesper_insight::render_playbook(&notes, 2_400),
                Err(e) => {
                    warn!(target: "vesperd", "the playbook could not be read: {e:#}");
                    None
                }
            });
            let extras = SessionExtras { instructions, playbook };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rt.block_on(session_runtime::build_session(&cfg, audio, flow, session_tracer, vectors, recording, extras))));
            let result = outcome.unwrap_or_else(|p| {
                let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "non-string panic".into());
                Err(anyhow::anyhow!("panic during backend init: {msg}"))
            });
            let _ = tx.send(result);
        });
        info!(target: "vesperd", ?origin, "📞 starting a call");
        self.starting = Some(Starting { origin, deadline, rx, cancelled: false, call_id, tracer, flow: followed, options });
        self.update(Update::Starting(origin));
    }

    fn on_built(&mut self, result: anyhow::Result<SessionHandle>) {
        let Some(Starting { origin, deadline, cancelled, call_id, tracer, flow, options, .. }) = self.starting.take() else { return };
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
        let mut record = CallRecord::with_id(
            call_id,
            route(&c.stt.provider, &c.stt.model),
            route(&c.tts.provider, &c.tts.model),
            route(&c.llm.provider, &c.llm.model),
            c.vad.backend.clone(),
        );
        record.flow = flow.and_then(|f| serde_json::to_value(f).ok());
        record.channel = options.channel.clone();
        record.direction = options.direction.clone();
        record.peer = options.peer.clone();
        record.requested_by = options.requested_by.clone();
        let record = Arc::new(Mutex::new(record));
        if let Some(greeting) = options.greeting.clone().filter(|g| !g.trim().is_empty()) {
            let director = handle.director.clone();
            tokio::spawn(async move {
                if let Err(e) = director.insert_speech(greeting).await {
                    warn!(target: "vesperd", "the greeting was not said: {e}");
                }
            });
        }
        let live = Live {
            origin,
            observer: handle.observer.clone(),
            director: handle.director.clone(),
            judge_armed: handle.judge_armed,
            rates: handle.rates,
            meter: handle.meter(),
            record: record.clone(),
            call_id,
            channel: options.channel.clone(),
            peer: options.peer.clone(),
            tag: options.tag.clone(),
        };
        info!(target: "vesperd", ?origin, %call_id, "📞 call live");
        self.call = Some(Running { handle, deadline, record, tracer, started: std::time::Instant::now(), events: 0, state: serde_json::Value::Null });
        self.live.send_replace(Some(live));
    }

    fn on_event(&mut self, ev: SessionEvent) {
        let Some(run) = &mut self.call else { return };
        run.handle.flush_on(&ev);
        {
            let mut record = run.record.lock().unwrap_or_else(|p| p.into_inner());
            record.apply(&ev);
            // Every event, in order, with what it changed; the whole state at the
            // first event and every phase change (any moment rebuilds from those).
            run.events += 1;
            let snap = record.snapshot();
            let state = serde_json::to_value(snap).unwrap_or_default();
            let changed = vesper_trace::diff(&run.state, &state);
            let keyframe = run.events == 1 || matches!(ev, SessionEvent::State(_));
            let stage = serde_json::to_value(snap.phase).ok().and_then(|p| p.as_str().map(str::to_string)).unwrap_or_default();
            run.tracer.event(run.events, run.started.elapsed().as_millis() as u64, snap.counters.turns, &stage, &ev, changed.as_ref(), keyframe.then_some(&state));
            run.state = state;
        }
        match ev {
            SessionEvent::Fatal(e) => self.end(Some(format!("Call ended: {e}"))),
            SessionEvent::ConversationEnded { success: true, .. } => self.end(Some("The conversation reached its goal.".into())),
            SessionEvent::ConversationEnded { reason, .. } => self.end(Some(format!("The conversation ended without reaching its goal: {reason}"))),
            _ => {}
        }
    }

    fn end(&mut self, reason: Option<String>) {
        if let Some(run) = self.finish(reason) {
            let (vectors, list) = (self.vectors.clone(), self.fillers.clone());
            tokio::spawn(async move {
                run.handle.end().await; // graceful teardown off the actor
                refresh_fillers(&vectors, &list); // what the call learned
            });
        }
    }

    /// Add (`text`, spoken in the user's cloned voice) or remove (`id`) a
    /// filler in the background; a failure reaches the doors as a notice.
    fn filler(&self, text: Option<String>, id: Option<u64>) {
        let Some(vectors) = self.vectors.clone() else {
            return self.update(Update::Failed("No vector store: fillers are off".into()));
        };
        if let (Some(l), Some(text)) = (&self.learn, &text) {
            // Speaking it takes a TTS call in the cloned voice: a durable job.
            let key = text.trim().to_lowercase();
            if let Err(e) = crate::learn::enqueue_fresh(&l.jobs, crate::learn::FILLER_ADD, &key, serde_json::json!({ "text": text })) {
                self.update(Update::Failed(format!("Filler “{text}” not queued: {e:#}")));
            }
            return;
        }
        let (config, list, updates) = (self.config.clone(), self.fillers.clone(), self.updates.clone());
        tokio::spawn(async move {
            let store = vectors.scoped(crate::factory::USER);
            let done = match (&text, id) {
                (Some(text), _) => crate::fillers::add_spoken(&config, store, text).await.map_err(|e| format!("Filler “{text}” not added: {e:#}")),
                (None, Some(id)) => crate::fillers::remove(&store, id).await.map_err(|e| format!("Filler not removed: {e:#}")),
                (None, None) => Ok(()),
            };
            if let Err(message) = done {
                let _ = updates.send(Update::Failed(message));
            }
            refresh_fillers(&Some(vectors), &list);
        });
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
                let analyze = self.learn.as_ref().filter(|_| self.config.insight.enabled).map(|l| l.jobs.clone());
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = store.save(&rec) {
                        warn!(target: "vesperd", "could not save history: {e:#}");
                        return;
                    }
                    // Learn from it in the background, once (keyed by the call).
                    if let Some(jobs) = analyze {
                        if let Err(e) = jobs.enqueue(crate::learn::ANALYZE, &rec.id.to_string(), serde_json::json!({ "call_id": rec.id }), vesper_jobs::Options::default().max_attempts(4)) {
                            warn!(target: "vesperd", "the call's analysis was not queued: {e:#}");
                        }
                    }
                });
            }
            rec
        });
        info!(target: "vesperd", ?reason, "📴 call ended");
        self.update(Update::Ended { reason, record: saved.map(Box::new) });
        Some(run)
    }

    fn update(&self, u: Update) {
        let _ = self.updates.send(u);
    }

    /// How long a call starting now may last (`None`: no limit), or why none
    /// may start: `[limits] call_minutes_per_hour` over the last 60 minutes of
    /// calls (from the trace store, so calls with nothing said count too).
    // ponytail: the window is read at the start only; time that frees up during a long call is not added.
    fn call_time_left(&self) -> Result<Option<std::time::Duration>, String> {
        let minutes = self.config.limits.call_minutes_per_hour;
        let Some(traces) = self.traces.as_ref().filter(|_| minutes > 0) else { return Ok(None) };
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let calls = traces.calls_since(now.saturating_sub(HOUR_MS)).map_err(|e| format!("Cannot start call: call time unknown: {e:#}"))?;
        let limit = u64::from(minutes) * 60_000;
        match limit.saturating_sub(used_ms(&calls, now)) {
            left if left >= MIN_CALL_MS => Ok(Some(std::time::Duration::from_millis(left))),
            _ => {
                let wait = free_in_ms(&calls, now, limit).div_ceil(60_000).max(1);
                Err(format!("You have used your {} for this hour. Try again in {wait} min.", call_minutes(minutes)))
            }
        }
    }
}

fn call_minutes(n: u32) -> String {
    format!("{n} call minute{}", if n == 1 { "" } else { "s" })
}

const HOUR_MS: u64 = 3_600_000;
/// The shortest call worth starting.
const MIN_CALL_MS: u64 = 15_000;

/// Call time in the hour before `now` (all ms).
fn used_ms(calls: &[(u64, u64)], now: u64) -> u64 {
    let from = now.saturating_sub(HOUR_MS);
    calls.iter().map(|&(start, end)| end.min(now).saturating_sub(start.max(from))).sum()
}

/// How long until a call of [`MIN_CALL_MS`] fits under `limit` again.
fn free_in_ms(calls: &[(u64, u64)], now: u64, limit: u64) -> u64 {
    (0..=HOUR_MS).step_by(10_000).find(|wait| used_ms(calls, now + wait) + MIN_CALL_MS <= limit).unwrap_or(HOUR_MS)
}

/// Until `deadline`; forever without one.
async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_time_counts_only_the_last_hour() {
        let now = 10 * HOUR_MS;
        let min = 60_000;
        // 3 min that ended 10 min ago, 1 min an hour and a half ago (outside).
        let calls = [(now - 13 * min, now - 10 * min), (now - 90 * min, now - 89 * min)];
        assert_eq!(used_ms(&calls, now), 3 * min);
        // Half a call is inside the window.
        assert_eq!(used_ms(&[(now - 61 * min, now - 59 * min)], now), min);
        // 5 min used, 5 allowed: free again once enough of it is over an hour old.
        let full = [(now - 20 * min, now - 15 * min)];
        let wait = free_in_ms(&full, now, 5 * min);
        assert!(wait > 0 && used_ms(&full, now + wait) + MIN_CALL_MS <= 5 * min);
        assert_eq!(free_in_ms(&calls, now, 5 * min), 0, "2 min left: a call fits now");
    }
}
