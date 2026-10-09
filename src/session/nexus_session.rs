//! # `session::nexus_session` — NexusSession
//!
//! **NEXUS — Network of EXchanges Unifying Stages.** One isolated orchestrator
//! per conversation: validates the config, wraps every backend in the
//! resilience layer, wires the stage queues and runs each stage under the
//! supervisor.
//!
//! ```text
//! let (session, io) = NexusSession::awaken(spec, backends, context)?;
//! io.input_tx  ← mic PCM          io.output_rx → speaker PCM
//! io.events_rx → SessionEvent stream (UI / transcripts / errors)
//! io.director  → external agents: interrupt · insert event / speech / sound
//! session.decommission().await;
//! ```

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinSet;
use tracing::info;

use crate::config::Spec;
use crate::context::ContextEngine;
use crate::error::{Fault, VesperResult};
use crate::events::{Events, Phase, SessionEvent, SessionEventRx};
use crate::interrupt::Halt;
use crate::resilience::{Check, Judge, Llm, Stt, Tts, Vad};
use crate::session::director::{Director, Insert};
use crate::session::supervisor::{supervise, StageFn};
use crate::control::{PipeRx, PipeTx};
use crate::stages::{
    chorus::{chorus_loop, ChorusIo, Segment},
    echo::{echo_loop, EchoIo},
    frame::frame_loop,
    oracle::{oracle_loop, OracleIo, Turn},
    pulse::{pulse_loop, PulseIo, Speech},
    scribe::{scribe_loop, QuerySlot, ScribeIo},
    shared, Ctx, Heartbeat, Shared,
};
use crate::context::SemanticCache;
use crate::traits::{AnswerCheck, Embedder, FillerBank, MemoryStore, Link, SpeechDecoder, SpeechSynth, ThinkingEngine, TurnJudge, VectorStore, VoiceActivation};

/// Every injected backend. Multi-provider slots are in priority order: the
/// first is primary, the rest are runtime fallbacks.
pub struct Backends {
    pub vad: Arc<dyn VoiceActivation>,
    pub stt: Vec<Arc<dyn SpeechDecoder>>,
    pub llm: Vec<Arc<dyn ThinkingEngine>>,
    pub tts: Vec<Arc<dyn SpeechSynth>>,
    /// Optional system-1 turn judge: ends a turn early, or plays a filler
    /// while the user goes on. Without one, only the silence timer ends a turn.
    pub turn_judge: Option<Arc<dyn TurnJudge>>,
    /// Optional embedder: enables the brain's semantic cache (filled by an
    /// external agent through the `Director`).
    pub embedder: Option<Arc<dyn Embedder>>,
    /// Optional system-1 check of a cached answer: as-is or as context.
    /// Without one, cached answers only ever reach the LLM as context.
    pub answer_check: Option<Arc<dyn AnswerCheck>>,
    /// Optional vector store owned by the application (shared by every call):
    /// where the semantic cache keeps its answers. Without one, a per-session
    /// in-memory store.
    pub store: Option<Arc<dyn VectorStore>>,
    /// Optional filler bank: a sound over the assistant that matches one of
    /// the user's fillers keeps it talking (no pause, no barge-in).
    pub fillers: Option<Arc<dyn FillerBank>>,
}

/// The consumer's side of a running session.
pub struct SessionIo {
    /// i16 LE mono PCM at `Spec::input_sample_rate_hz`, any chunk size.
    /// Unbounded: capture never waits on the pipeline (a slow stage queues
    /// audio instead of stalling — or dropping — the microphone).
    pub input_tx: mpsc::UnboundedSender<Vec<u8>>,
    /// i16 LE mono PCM at `Spec::output_sample_rate_hz`. On
    /// `SessionEvent::BargeIn`, drain this and flush the device buffer.
    pub output_rx: mpsc::Receiver<Vec<u8>>,
    /// Bounded event stream; telemetry is shed if it is not drained.
    pub events_rx: SessionEventRx,
    /// For external agents: interrupt, or insert events, speech and sound.
    pub director: Director,
    events: Events,
}

impl SessionIo {
    /// Where the application reports what it did for the session, e.g. a
    /// `SessionEvent::Prepared` for a local model it loaded before the call.
    pub fn events(&self) -> Events {
        self.events.clone()
    }
}

/// A running voice conversation. Dropping it shuts everything down.
pub struct NexusSession {
    halt: Arc<Halt>,
    tasks: JoinSet<()>,
}

/// Longest `decommission` waits for stages to exit before aborting them.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

impl NexusSession {
    /// Validate, wire and start the session. Must be called inside a Tokio runtime.
    pub fn awaken(spec: Spec, backends: Backends, context: ContextEngine) -> VesperResult<(Self, SessionIo)> {
        spec.validate()?;
        for (slot, n) in [("stt", backends.stt.len()), ("llm", backends.llm.len()), ("tts", backends.tts.len())] {
            if n == 0 {
                return Err(Fault::ConfigInvalid(format!("no {slot} backend configured")));
            }
        }
        let spec = Arc::new(spec);
        let halt = Arc::new(Halt::new());
        let (events, events_rx) = Events::channel(spec.event_queue_capacity);
        let ctx = Ctx::new(spec, halt.clone(), events.clone());
        context.attach(events.clone());

        let (bus, output_rx) = Bus::new(&ctx, backends, context);
        let prewarm = {
            // Voice the judge's fillers now, so the phrase cache plays them
            // instantly — and the trouble phrases, so they play even when the
            // TTS is what broke.
            let mut phrases = bus.judge.fillers();
            phrases.extend(crate::stages::Trouble::ALL.map(|t| t.phrase().to_string()));
            let (tts, halt) = (bus.tts.clone(), halt.clone());
            async move {
                let voice = async {
                    for p in phrases {
                        if let Err(e) = tts.synthesize(&p).await {
                            tracing::warn!(target: "nexus_session", phrase = %p, "could not pre-voice filler: {e:#}");
                        }
                    }
                };
                tokio::select! {
                    _ = halt.killed() => {}
                    _ = voice => {}
                }
            }
        };
        let director = Director::new(bus.insert_tx.clone(), halt.clone(), events.clone(), bus.cache.clone());
        let io = SessionIo { input_tx: bus.input_tx.clone(), output_rx, events_rx, director, events: events.clone() };

        // Ready before the first turn: the LLM's prompt cache (warmed again
        // whenever the history changes — a turn settled, a compaction done —
        // as soon as the LLM is free), the live voice connection, and the
        // STT's live connection opening (and any drop and reopen) reported.
        {
            let llm = bus.llm.clone();
            bus.context.on_change(Arc::new(move |prompt| llm.warm_when_free(prompt)));
            bus.tts.prepare_live();
            if let Some(mut links) = bus.stt.links() {
                let events = events.clone();
                tokio::spawn(async move {
                    let what = "live speech-to-text connection";
                    while let Some(link) = links.recv().await {
                        events.emit(match link {
                            Link::Open(took) => SessionEvent::Prepared { module: "stt".into(), what: what.into(), ms: took.as_millis() as u64, ok: true },
                            Link::Failed(took, why) => SessionEvent::Prepared { module: "stt".into(), what: format!("{what}: {why}"), ms: took.as_millis() as u64, ok: false },
                            Link::Lost(why) => SessionEvent::Disconnected { module: "stt".into(), what: format!("{what} lost: {why}") },
                        });
                    }
                });
            }
        }

        // Each closure builds a fresh stage from the bus, so restarts reuse its queues.
        let stages = vec![
            stage(&bus, "frame", |b, _| Box::pin(frame_loop(b.ctx.clone(), b.input_rx.clone(), b.vad_tx.clone()))),
            stage(&bus, "pulse", |b, hb| Box::pin(pulse_loop(b.ctx.clone(), hb, b.pulse(), b.vad.clone(), b.stt.clone()))),
            stage(&bus, "scribe", |b, hb| Box::pin(scribe_loop(b.ctx.clone(), hb, b.scribe(), b.stt.clone(), b.judge.clone(), b.context.clone()))),
            stage(&bus, "oracle", |b, _| Box::pin(oracle_loop(b.ctx.clone(), b.oracle(), b.llm.clone(), b.context.clone()))),
            stage(&bus, "chorus", |b, hb| Box::pin(chorus_loop(b.ctx.clone(), hb, b.chorus(), b.tts.clone()))),
            stage(&bus, "echo", |b, _| Box::pin(echo_loop(b.ctx.clone(), b.echo()))),
        ];

        let mut tasks = JoinSet::new();
        supervise(&mut tasks, &ctx, stages);
        tasks.spawn(prewarm);
        events.emit(SessionEvent::State(Phase::Listening));
        info!(target: "nexus_session", "✅ VESPER awake — 6 supervised stages");
        Ok((Self { halt, tasks }, io))
    }

    /// Stop every stage and wait for them (aborting stragglers after a grace period).
    pub async fn decommission(mut self) {
        self.halt.decommission();
        let drain = async { while self.tasks.join_next().await.is_some() {} };
        if tokio::time::timeout(SHUTDOWN_GRACE, drain).await.is_err() {
            self.tasks.abort_all();
        }
        info!(target: "nexus_session", "💤 VESPER decommissioned");
    }
}

/// Every queue, signal and backend of one session, built once. Stages take
/// only their own ends through the per-stage accessors, so each stage's
/// inputs and outputs stay explicit in its `*Io` struct.
#[derive(Clone)]
struct Bus {
    ctx: Ctx,
    // Backends (resilient wrappers) + the context engine.
    vad: Arc<Vad>,
    stt: Arc<Stt>,
    judge: Judge,
    llm: Arc<Llm>,
    tts: Arc<Tts>,
    context: ContextEngine,
    cache: Option<Arc<SemanticCache>>,
    fillers: Option<Arc<dyn FillerBank>>,
    check: Arc<Check>,
    on_air: crate::stages::scribe::OnAir,
    // Queues, in pipeline order.
    input_tx: mpsc::UnboundedSender<Vec<u8>>,
    input_rx: Shared<mpsc::UnboundedReceiver<Vec<u8>>>,
    vad_tx: mpsc::UnboundedSender<Vec<f32>>,
    vad_rx: Shared<mpsc::UnboundedReceiver<Vec<f32>>>,
    seg_tx: mpsc::UnboundedSender<Speech>,
    seg_rx: Shared<mpsc::UnboundedReceiver<Speech>>,
    turn_tx: PipeTx<Turn>,
    turn_rx: Shared<PipeRx<Turn>>,
    audio_tx: PipeTx<Segment>,
    audio_rx: Shared<PipeRx<Segment>>,
    output_tx: mpsc::Sender<Vec<u8>>,
    insert_tx: mpsc::Sender<Insert>,
    insert_rx: Shared<mpsc::Receiver<Insert>>,
    phrase_tx: mpsc::Sender<String>,
    phrase_rx: Shared<mpsc::Receiver<String>>,
    aside_tx: mpsc::UnboundedSender<crate::stages::oracle::Aside>,
    aside_rx: Shared<mpsc::UnboundedReceiver<crate::stages::oracle::Aside>>,
    // Signals.
    unsent: Arc<watch::Sender<bool>>,
    slot: QuerySlot,
    brain: Arc<Notify>,
}

impl Bus {
    /// The bus plus the consumer's speaker-PCM receiver.
    fn new(ctx: &Ctx, backends: Backends, context: ContextEngine) -> (Self, mpsc::Receiver<Vec<u8>>) {
        let (spec, events) = (&ctx.spec, &ctx.events);
        let tts = Arc::new(Tts::new(backends.tts, spec, events.clone()));
        // The input path (mic → frame → VAD → ASR) is unbounded end to end:
        // no stage ever waits on the next, as with asyncio queues.
        let (input_tx, input_rx) = mpsc::unbounded_channel();
        let (output_tx, output_rx) = mpsc::channel(spec.output_queue_capacity);
        let (vad_tx, vad_rx) = mpsc::unbounded_channel();
        let (seg_tx, seg_rx) = mpsc::unbounded_channel();
        // The text queue: the turn playing, an event's reply generated behind
        // it, and room for one more (a phrase before a reply).
        // The reply path's queues obey the control (stop / resume / restart).
        let (turn_tx, turn_rx) = ctx.halt.control().pipe(4);
        let (insert_tx, insert_rx) = mpsc::channel(64);
        // System 1's phrases: one waiting at most (a stale filler is worthless).
        let (phrase_tx, phrase_rx) = mpsc::channel(1);
        let (aside_tx, aside_rx) = mpsc::unbounded_channel();
        let (audio_tx, audio_rx) = ctx.halt.control().pipe(spec.audio_out_queue_capacity);
        let bus = Self {
            vad: Arc::new(Vad::new(backends.vad)),
            stt: Arc::new(Stt::new(backends.stt, spec, events.clone())),
            judge: Judge::new(backends.turn_judge),
            llm: Arc::new(Llm::new(backends.llm, spec, events.clone())),
            tts,
            context,
            cache: backends.embedder.map(|e| Arc::new(SemanticCache::new(e, backends.store.clone().unwrap_or_else(|| Arc::new(MemoryStore::default())), spec))),
            fillers: backends.fillers.clone(),
            check: Arc::new(Check::new(backends.answer_check)),
            on_air: Arc::default(),
            input_tx,
            input_rx: shared(input_rx),
            vad_tx,
            vad_rx: shared(vad_rx),
            seg_tx,
            seg_rx: shared(seg_rx),
            turn_tx,
            turn_rx: shared(turn_rx),
            audio_tx,
            audio_rx: shared(audio_rx),
            output_tx,
            insert_tx,
            insert_rx: shared(insert_rx),
            phrase_tx,
            phrase_rx: shared(phrase_rx),
            aside_tx,
            aside_rx: shared(aside_rx),
            unsent: Arc::new(watch::Sender::new(false)),
            slot: QuerySlot::default(),
            brain: Arc::new(Notify::new()),
            ctx: ctx.clone(),
        };
        (bus, output_rx)
    }

    fn pulse(&self) -> PulseIo {
        PulseIo { vad_rx: self.vad_rx.clone(), seg_tx: self.seg_tx.clone(), unsent: self.unsent.clone(), fillers: self.fillers.clone() }
    }

    fn scribe(&self) -> ScribeIo {
        ScribeIo {
            seg_rx: self.seg_rx.clone(),
            slot: self.slot.clone(),
            unsent: self.unsent.subscribe(),
            brain: self.brain.clone(),
            phrases: self.phrase_tx.clone(),
            asides: self.aside_tx.clone(),
            on_air: self.on_air.clone(),
            check: self.check.clone(),
            fillers: self.fillers.clone(),
            voice: self.tts.clone(),
        }
    }

    fn oracle(&self) -> OracleIo {
        OracleIo {
            brain: self.brain.clone(),
            slot: self.slot.clone(),
            turn_tx: self.turn_tx.clone(),
            inserts: self.insert_rx.clone(),
            phrases: self.phrase_rx.clone(),
            asides: self.aside_rx.clone(),
            cache: self.cache.clone(),
            check: self.check.clone(),
            on_air: self.on_air.clone(),
            tokens: self.tts.streams_text(),
        }
    }

    fn chorus(&self) -> ChorusIo {
        ChorusIo { turn_rx: self.turn_rx.clone(), seg_tx: self.audio_tx.clone(), tokens: self.tts.streams_text() }
    }

    fn echo(&self) -> EchoIo {
        EchoIo { seg_rx: self.audio_rx.clone(), output_tx: self.output_tx.clone() }
    }
}

/// A supervised stage built from the bus.
fn stage(bus: &Bus, name: &'static str, build: fn(Bus, Arc<Heartbeat>) -> BoxFuture<'static, ()>) -> (&'static str, StageFn) {
    let bus = bus.clone();
    (name, Box::new(move |hb| build(bus.clone(), hb)))
}

impl Drop for NexusSession {
    fn drop(&mut self) {
        // Dropping the JoinSet aborts the runners, whose owned stage tasks abort too.
        self.halt.decommission();
    }
}
