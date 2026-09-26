//! # `session::nexus_session` — NexusSession
//!
//! **NEXUS — Network of EXchanges Unifying Stages.** One isolated orchestrator
//! per conversation: validates the config, wraps every backend in the
//! resilience layer, wires the stage queues and runs each stage under the
//! supervisor.
//!
//! ```text
//! let (session, io) = NexusSession::awaken(spec, backends, memory)?;
//! io.input_tx  ← mic PCM          io.output_rx → speaker PCM
//! io.events_rx → SessionEvent stream (UI / transcripts / errors)
//! session.decommission().await;
//! ```

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinSet;
use tracing::info;

use crate::config::Spec;
use crate::error::{Fault, VesperResult};
use crate::events::{Events, Phase, SessionEvent, SessionEventRx};
use crate::interrupt::Halt;
use crate::memory::EngramHandle;
use crate::resilience::{Eou, Llm, Stt, Tts, Vad};
use crate::session::supervisor::{supervise, StageFn};
use crate::stages::{
    chorus::{chorus_loop, ChorusIo},
    echo::{echo_loop, EchoIo},
    frame::frame_loop,
    oracle::{oracle_loop, OracleIo},
    pulse::{pulse_loop, PulseIo},
    scribe::{scribe_loop, QuerySlot, ScribeIo},
    shared,
    verdict::{verdict_loop, VerdictIo},
    Ctx,
};
use crate::traits::{
    AudioTurnDetector, SpeechDecoder, SpeechSynth, TextTurnDetector, ThinkingEngine,
    VoiceActivation,
};

/// Every injected backend. Multi-provider slots are in priority order: the
/// first is primary, the rest are runtime fallbacks.
pub struct Backends {
    pub vad: Arc<dyn VoiceActivation>,
    pub stt: Vec<Arc<dyn SpeechDecoder>>,
    pub llm: Vec<Arc<dyn ThinkingEngine>>,
    pub tts: Vec<Arc<dyn SpeechSynth>>,
    /// Optional fast-path end-of-turn detectors (both needed for the fast path).
    pub audio_eou: Option<Arc<dyn AudioTurnDetector>>,
    pub text_eou: Option<Arc<dyn TextTurnDetector>>,
}

/// The consumer's side of a running session.
pub struct SessionIo {
    /// i16 LE mono PCM at `Spec::input_sample_rate_hz`, any chunk size.
    pub input_tx: mpsc::Sender<Vec<u8>>,
    /// i16 LE mono PCM at `Spec::output_sample_rate_hz`. On
    /// `SessionEvent::BargeIn`, drain this and flush the device buffer.
    pub output_rx: mpsc::Receiver<Vec<u8>>,
    /// Bounded event stream; telemetry is shed if it is not drained.
    pub events_rx: SessionEventRx,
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
    pub fn awaken(spec: Spec, backends: Backends, memory: EngramHandle) -> VesperResult<(Self, SessionIo)> {
        spec.validate()?;
        for (slot, n) in [("stt", backends.stt.len()), ("llm", backends.llm.len()), ("tts", backends.tts.len())] {
            if n == 0 {
                return Err(Fault::ConfigInvalid(format!("no {slot} backend configured")));
            }
        }
        let spec = Arc::new(spec);
        let halt = Arc::new(Halt::new());
        let (events, events_rx) = Events::channel(spec.event_queue_capacity);
        let ctx = Ctx::new(spec.clone(), halt.clone(), events.clone());

        // ── Resilient backends ────────────────────────────────────────────
        let vad = Arc::new(Vad::new(backends.vad, &spec));
        let stt = Arc::new(Stt::new(backends.stt, &spec, events.clone()));
        let llm = Arc::new(Llm::new(backends.llm, &spec, events.clone()));
        let tts = Arc::new(Tts::new(backends.tts, &spec, events.clone()));
        let (audio_threshold, text_threshold) = match (&backends.audio_eou, &backends.text_eou) {
            (Some(_), Some(t)) => (spec.audio_eou_threshold, t.threshold(&spec.language)),
            _ => (f32::INFINITY, f32::INFINITY), // fast path needs both detectors
        };
        let eou = Eou { audio: backends.audio_eou, text: backends.text_eou, timeout: Duration::from_millis(spec.eou_timeout_ms) };

        // ── Queues and gate signals ───────────────────────────────────────
        let (input_tx, input_rx) = mpsc::channel(256);
        let (output_tx, output_rx) = mpsc::channel(spec.output_queue_capacity);
        let (vad_tx, vad_rx) = mpsc::channel(64);
        let (seg_tx, seg_rx) = mpsc::channel(8);
        let (turn_tx, turn_rx) = mpsc::channel(1);
        let (audio_tx, audio_rx) = mpsc::channel(spec.audio_out_queue_capacity);
        let (input_rx, vad_rx, seg_rx, turn_rx, audio_rx) =
            (shared(input_rx), shared(vad_rx), shared(seg_rx), shared(turn_rx), shared(audio_rx));
        let pending = Arc::new(watch::Sender::new(0usize));
        let timer = Arc::new(watch::Sender::new(false));
        let audio_eou = Arc::new(watch::Sender::new(0.0f32));
        let text_eou = Arc::new(watch::Sender::new(0.0f32));
        let slot: QuerySlot = Arc::default();
        let brain = Arc::new(Notify::new());

        // ── Stages (each closure builds a fresh instance for restarts) ────
        let stages: Vec<(&'static str, StageFn)> = vec![
            ("frame", {
                let (ctx, input_rx, vad_tx) = (ctx.clone(), input_rx, vad_tx);
                Box::new(move |_| Box::pin(frame_loop(ctx.clone(), input_rx.clone(), vad_tx.clone())))
            }),
            ("pulse", {
                let (ctx, vad, eou) = (ctx.clone(), vad, eou.clone());
                let (vad_rx, seg_tx, pending, timer, audio_eou) = (vad_rx, seg_tx, pending.clone(), timer.clone(), audio_eou.clone());
                Box::new(move |hb| {
                    let io = PulseIo { vad_rx: vad_rx.clone(), seg_tx: seg_tx.clone(), pending: pending.clone(), timer: timer.clone(), audio_eou: audio_eou.clone() };
                    Box::pin(pulse_loop(ctx.clone(), hb, io, vad.clone(), eou.clone()))
                })
            }),
            ("scribe", {
                let (ctx, stt, eou) = (ctx.clone(), stt, eou);
                let (seg_rx, slot, pending, text_eou) = (seg_rx, slot.clone(), pending.clone(), text_eou.clone());
                Box::new(move |hb| {
                    let io = ScribeIo { seg_rx: seg_rx.clone(), slot: slot.clone(), pending: pending.clone(), text_eou: text_eou.clone() };
                    Box::pin(scribe_loop(ctx.clone(), hb, io, stt.clone(), eou.clone()))
                })
            }),
            ("verdict", {
                let ctx = ctx.clone();
                let (pending, timer, audio_eou, text_eou, brain) = (pending, timer, audio_eou, text_eou, brain.clone());
                Box::new(move |_| {
                    let io = VerdictIo {
                        pending: pending.subscribe(),
                        timer: timer.subscribe(),
                        audio_eou: audio_eou.subscribe(),
                        text_eou: text_eou.subscribe(),
                        audio_threshold,
                        text_threshold,
                        brain: brain.clone(),
                        timer_tx: timer.clone(),
                    };
                    Box::pin(verdict_loop(ctx.clone(), io))
                })
            }),
            ("oracle", {
                let (ctx, llm, memory) = (ctx.clone(), llm, memory);
                let (brain, slot, turn_tx) = (brain, slot, turn_tx);
                Box::new(move |_| {
                    let io = OracleIo { brain: brain.clone(), slot: slot.clone(), turn_tx: turn_tx.clone() };
                    Box::pin(oracle_loop(ctx.clone(), io, llm.clone(), memory.clone()))
                })
            }),
            ("chorus", {
                let (ctx, tts) = (ctx.clone(), tts);
                let (turn_rx, audio_tx) = (turn_rx, audio_tx);
                Box::new(move |hb| {
                    let io = ChorusIo { turn_rx: turn_rx.clone(), seg_tx: audio_tx.clone() };
                    Box::pin(chorus_loop(ctx.clone(), hb, io, tts.clone()))
                })
            }),
            ("echo", {
                let ctx = ctx.clone();
                let (audio_rx, output_tx) = (audio_rx, output_tx);
                Box::new(move |_| {
                    let io = EchoIo { seg_rx: audio_rx.clone(), output_tx: output_tx.clone() };
                    Box::pin(echo_loop(ctx.clone(), io))
                })
            }),
        ];

        let mut tasks = JoinSet::new();
        supervise(&mut tasks, &ctx, stages);
        events.emit(SessionEvent::State(Phase::Listening));
        info!(target: "nexus_session", "✅ VESPER awake — 7 supervised stages");
        Ok((Self { halt, tasks }, SessionIo { input_tx, output_rx, events_rx }))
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

impl Drop for NexusSession {
    fn drop(&mut self) {
        // Dropping the JoinSet aborts the runners, whose owned stage tasks abort too.
        self.halt.decommission();
    }
}
