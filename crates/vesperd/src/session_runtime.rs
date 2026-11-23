//! One live call: backends from the factory, a [`NexusSession`], and its
//! audio — this machine's devices or the web app's browser — wired to its PCM
//! channels. Pipeline logic stays in the core; this file only composes.

use std::sync::Arc;

use tokio::sync::{broadcast, mpsc};
use vesper::context::ContextEngine;
use vesper::traits::{tools_guide, TrackAudio};
use vesper::{Director, NexusSession, Observer, SessionEvent, Stamped};
use vesper_link::AppConfig;

use crate::audio::{BrowserAudio, Duplex, FileAudio, Meter, PLAYBACK_LATENCY_MS};
use crate::factory;
use crate::recorder::{self, Recorder};

/// Where a call's audio comes from and goes to.
pub enum AudioSource {
    /// This machine's mic + speaker (or `VESPER_MIC_FILE` for a headless run).
    Device,
    /// A remote end — the web app's browser (WebSocket or WebRTC) or a phone
    /// line — its mic in, the reply out (i16 LE mono PCM at the session's
    /// rates). `latency_ms`: its playback buffer plus the network, so the
    /// heard prefix on barge-in stays accurate.
    Stream { mic: mpsc::UnboundedReceiver<Vec<u8>>, speaker: mpsc::Sender<Vec<u8>>, latency_ms: u32 },
}

/// Per-call additions to what the config says.
#[derive(Default, Clone)]
pub struct SessionExtras {
    /// The call it is (its tools keep their state per call).
    pub call_id: Option<uuid::Uuid>,
    /// Added to the session instruction (e.g. the task an agent gave the call).
    pub instructions: Option<String>,
    /// The lessons from earlier calls (`vesper-insight`'s playbook).
    pub playbook: Option<String>,
}

/// The playbook as a context source: the same text in every prompt of the call.
struct Playbook(String);

#[async_trait::async_trait]
impl vesper::context::ContextSource for Playbook {
    fn name(&self) -> &str {
        "playbook"
    }
    async fn render(&self, _: &vesper::context::ContextView<'_>) -> Option<String> {
        Some(self.0.clone())
    }
}

/// A running call. `end()` shuts it down gracefully; dropping it also stops
/// everything (session kill switch, devices, worker threads).
pub struct SessionHandle {
    /// The call's observability feed (also handed to the doors).
    pub observer: Observer,
    events: broadcast::Receiver<Stamped>,
    /// Lets external agents steer the call.
    pub director: Director,
    /// A turn judge is configured (early end of turn + fillers).
    pub judge_armed: bool,
    /// Session PCM rates: (input, output).
    pub rates: (u32, u32),
    // Field order = drop order: the session stops before the devices close.
    session: Option<NexusSession>,
    audio: Audio,
    /// The whole call as one recording.
    recorder: Option<Arc<Recorder>>,
}

enum Audio {
    Devices(Duplex),
    File(FileAudio),
    Browser(BrowserAudio),
}

impl SessionHandle {
    /// Feed every session event through here: a barge-in or a hold flushes
    /// queued playback (on resume the session resends from the cut).
    pub fn flush_on(&self, ev: &SessionEvent) {
        if matches!(ev, SessionEvent::BargeIn | SessionEvent::PlaybackHeld) {
            if let Some(r) = &self.recorder {
                r.cut();
            }
            match &self.audio {
                Audio::Devices(d) => d.flush(),
                Audio::File(f) => f.flush(),
                Audio::Browser(b) => b.flush(),
            }
        }
    }

    pub fn meter(&self) -> Meter {
        match &self.audio {
            Audio::Devices(d) => d.meter(),
            Audio::File(f) => f.meter(),
            Audio::Browser(b) => b.meter(),
        }
    }

    /// The call's next event, or `None` once its audio went away (the
    /// browser disconnected).
    pub async fn next(&mut self) -> Option<SessionEvent> {
        let hung_up = async {
            match &mut self.audio {
                Audio::Browser(b) => b.hung_up().await,
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            () = hung_up => None,
            ev = next_event(&mut self.events) => Some(ev),
        }
    }

    pub async fn end(mut self) {
        if let Some(s) = self.session.take() {
            s.decommission().await;
        }
    }
}

/// Validate, load every backend, start the session and connect its audio.
/// `tracer`: where this call's provider calls are recorded.
/// `vectors`: the store every call shares. `recording`: where the whole call
/// is recorded (`None`: nowhere). `flow`: the call flow it follows (`None`: an
/// open conversation). `extras`: what this call adds to the config.
pub async fn build_session(cfg: &AppConfig, source: AudioSource, flow: Option<vesper::conversation::ConversationDef>, tracer: vesper::trace::Tracer, vectors: Option<Arc<vesper_store::Store>>, recording: Option<std::path::PathBuf>, extras: SessionExtras) -> anyhow::Result<SessionHandle> {
    let built = factory::build(cfg, &vesper_http::Http::new(tracer)?, vectors.as_ref(), extras.call_id)?;
    let judge_armed = built.backends.turn_judge.is_some();
    // Tell the LLM which audio tags the (primary) voice performs.
    let mut context_cfg = cfg.context.clone();
    // The modules templates read: `@tts.guide`, `@llm.model`, `@flow.name`, `@tools`…
    context_cfg.settings = cfg.module_values(flow.as_ref());
    context_cfg.tts_guide = context_cfg.settings["tts"]["guide"].as_str().unwrap_or_default().to_string();
    context_cfg.tools_guide = tools_guide(&factory::all_tools(cfg));
    context_cfg.conversation = flow.map(|def| Arc::new(vesper::conversation::Conversation::new(def)));
    if let Some(task) = extras.instructions.filter(|t| !t.trim().is_empty()) {
        let base = context_cfg.session_instruction.trim();
        context_cfg.session_instruction = if base.is_empty() { task } else { format!("{base}\n\n{task}") };
    }
    let sources: Vec<Arc<dyn vesper::context::ContextSource>> = extras.playbook.filter(|p| !p.trim().is_empty()).map(|p| Arc::new(Playbook(p)) as _).into_iter().collect();
    let target = context_cfg.summary_target_chars;
    let context = ContextEngine::spawn_with(context_cfg, Arc::new(vesper::context::LlmSummarizer::new(built.summarizer, target)), sources)?;
    let mut spec = cfg.blueprint.clone();
    // The configured value is extra device delay; add our own playback
    // buffering so the heard-prefix on barge-in matches what was audible.
    let buffering = match &source {
        AudioSource::Device => PLAYBACK_LATENCY_MS,
        AudioSource::Stream { latency_ms, .. } => *latency_ms,
    };
    spec.output_latency_ms = spec.output_latency_ms.saturating_add(buffering);
    let rates = (spec.input_sample_rate_hz, spec.output_sample_rate_hz);
    let heard_after = std::time::Duration::from_millis(u64::from(spec.output_lead_ms) + u64::from(spec.output_latency_ms));
    let capacity = spec.output_queue_capacity;
    let (session, io) = NexusSession::awaken(spec, built.backends, context)?;
    // One time 0 for the events and the recording, so they line up exactly.
    let t0 = std::time::Instant::now();
    let (observer, events) = Observer::spawn_listening(io.events_rx, t0);
    let recorder = recording.and_then(|path| {
        Recorder::create(&path, rates.0, rates.1, heard_after, t0, cfg.vad.isolate_voice || cfg.vad.hush).map_err(|e| tracing::warn!(target: "vesperd", "call not recorded: {e:#}")).ok()
    });
    let (input_tx, output_rx) = match &recorder {
        Some(r) => {
            let (rec, mut tracks) = (r.clone(), io.tracks_rx);
            tokio::spawn(async move {
                while let Some(track) = tracks.recv().await {
                    match track {
                        TrackAudio::Heard(at, voice) => rec.heard(at, &voice),
                        TrackAudio::Sent(at, voice) => rec.sent(at, &voice),
                    }
                }
            });
            recorder::tap(r.clone(), io.input_tx, io.output_rx, capacity)
        }
        None => (io.input_tx, io.output_rx),
    };
    let audio = match source {
        AudioSource::Stream { mic, speaker, .. } => Audio::Browser(BrowserAudio::start(mic, speaker, input_tx, output_rx)),
        AudioSource::Device => match std::env::var("VESPER_MIC_FILE") {
            Ok(files) if !files.is_empty() => Audio::File(FileAudio::start(&files, rates.0, rates.1, input_tx, output_rx)?),
            _ => Audio::Devices(Duplex::start(rates.0, rates.1, input_tx, output_rx)?),
        },
    };
    Ok(SessionHandle { events, observer, director: io.director, judge_armed, rates, session: Some(session), audio, recorder })
}

async fn next_event(events: &mut broadcast::Receiver<Stamped>) -> SessionEvent {
    loop {
        match events.recv().await {
            Ok(stamped) => return stamped.event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}
