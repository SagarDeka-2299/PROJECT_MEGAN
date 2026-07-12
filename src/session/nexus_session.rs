//! # `session::nexus_session` — NexusSession
//!
//! **NEXUS — Network of EXchanges Unifying Stages.** One fully isolated,
//! per-conversation orchestrator that wires all nine pipeline stages together
//! and manages their shared state.
//!
//! ## One Session = One Conversation
//!
//! Each incoming voice call creates exactly one `NexusSession`.
//! Sessions share no global state — they may run in parallel safely.
//! The underlying gRPC/HTTP channels to ASR/TTS/LLM services can be shared
//! between sessions at the infrastructure level (e.g. via `Arc<Channel>`
//! for `tonic`) without any changes to this struct.
//!
//! ## Lifecycle
//! ```text
//! NexusSession::new()  →  awaken()  →  [feed PCM, receive audio]  →  decommission()
//! ```
//!
//! ## Public Interface
//! ```rust,ignore
//! // Push microphone audio
//! session.input_tx.send(pcm_bytes).await?;
//!
//! // Read spoken audio for client
//! while let Some(chunk) = session.output_rx.recv().await {
//!     ws_sink.send(chunk).await?;
//! }
//! ```

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinSet;
use tracing::info;

use crate::config::Spec;
use crate::interrupt::Halt;
use crate::memory::{config::EngramConfig, memory_node::EngramHandle};
use crate::session::events::{SessionEvent, SessionEventRx, SessionEventTx, Phase};
use crate::stages::{
    oracle::oracle_loop,
    pulse::pulse_loop,
    frame::frame_loop,
    scribe::scribe_loop,
    verdict::verdict_loop,
    echo::echo_loop,
    chorus::chorus_loop,
};
use crate::traits::{
    AudioTurnDetector, SpeechDecoder, SpeechSynth, TextTurnDetector, ThinkingEngine,
    VoiceActivation,
};

/// A single isolated voice conversation — the full VESPER pipeline.
///
/// Type parameters correspond to the four injectable AI backends.
/// Use concrete types or `Arc<dyn Trait>` wrapped in `Box` for dynamic dispatch.
pub struct NexusSession {
    config: Arc<Spec>,

    // ── Injected AI backends ───────────────────────────────────────────────
    vad: Arc<dyn VoiceActivation>,
    asr: Arc<dyn SpeechDecoder>,
    tts: Arc<dyn SpeechSynth>,
    llm: Arc<dyn ThinkingEngine>,

    // ── Optional fast-path turn detectors ─────────────────────────────────
    /// When set, runs continuously after VAD on a rolling audio tail and
    /// publishes `P(end-of-turn)` to the Verdict's fast path.
    audio_turn_detector: Option<Arc<dyn AudioTurnDetector>>,
    /// When set, runs after each STT update on the rolling transcript and
    /// publishes `P(end-of-turn)` to the Verdict's fast path.
    text_turn_detector: Option<Arc<dyn TextTurnDetector>>,

    // ── Shared interrupt bus ───────────────────────────────────────────────
    halt: Arc<Halt>,

    // ── Shared memory (Engram actor handle) ────────────────────────
    memory: EngramHandle,

    // ── Public channels ────────────────────────────────────────────────────
    /// **Push raw i16 PCM bytes from the client microphone into this sender.**
    ///
    /// Chunks may be any size — `frame_loop` normalises them.
    pub input_tx: mpsc::Sender<Vec<u8>>,

    /// **Receive i16 PCM bytes to send back to the client speaker.**
    ///
    /// Drain this receiver and forward to your WebSocket / WebRTC sink.
    pub output_rx: mpsc::Receiver<Vec<u8>>,

    /// **Receive structured [`SessionEvent`]s for UI / transcript capture / etc.**
    ///
    /// `take()` this once; subsequent reads return `None`. Dropping the
    /// receiver simply means downstream events are discarded — stages
    /// continue running.
    pub events_rx: Option<SessionEventRx>,
    events_tx: Option<SessionEventTx>,

    // Internal channel pairs (held until `awaken()` spawns tasks)
    input_rx: Option<mpsc::Receiver<Vec<u8>>>,
    output_tx: Option<mpsc::Sender<Vec<u8>>>,

    // Spawned task handles
    tasks: Option<JoinSet<()>>,
}

impl NexusSession {
    /// Create a new `NexusSession` with the given config and AI backends.
    ///
    /// The session is **inert** until [`awaken()`] is called.
    ///
    /// [`awaken()`]: NexusSession::awaken
    pub fn new(
        config: Spec,
        vad: Arc<dyn VoiceActivation>,
        asr: Arc<dyn SpeechDecoder>,
        tts: Arc<dyn SpeechSynth>,
        llm: Arc<dyn ThinkingEngine>,
    ) -> Self {
        Self::with_turn_detectors(config, vad, asr, tts, llm, None, None)
    }

    /// Full constructor, including optional fast-path turn detectors.
    ///
    /// Pass `None` for either detector to disable that detector — the gate
    /// then falls back to the silence-timer slow path for any user turn that
    /// the missing detector would have voted on.
    pub fn with_turn_detectors(
        config: Spec,
        vad: Arc<dyn VoiceActivation>,
        asr: Arc<dyn SpeechDecoder>,
        tts: Arc<dyn SpeechSynth>,
        llm: Arc<dyn ThinkingEngine>,
        audio_turn_detector: Option<Arc<dyn AudioTurnDetector>>,
        text_turn_detector: Option<Arc<dyn TextTurnDetector>>,
    ) -> Self {
        // Default memory: in-process recall, a default VESPER charter, and a
        // summarizer that reuses the conversation LLM (a "summarizer sub-agent").
        // A caller can override the whole handle via `with_turn_detectors_and_memory`.
        let summarizer = std::sync::Arc::new(crate::memory::summary::LlmSummarizer::new(llm.clone()));
        let memory = EngramHandle::spawn(
            EngramConfig::default(),
            std::sync::Arc::new(crate::memory::checkpoint::VoidRecall),
            crate::memory::directive::Constitution::default(),
            summarizer,
            std::sync::Arc::new(crate::memory::budget::HeuristicCounter),
        );
        Self::with_turn_detectors_and_memory(
            config, vad, asr, tts, llm, audio_turn_detector, text_turn_detector, memory,
        )
    }

    /// Construct with a caller-supplied [`EngramHandle`]. Lets the
    /// caller pre-seed `system_instruction` / `session_instruction` in
    /// [`EngramConfig`] before the session is born.
    #[allow(clippy::too_many_arguments)]
    pub fn with_turn_detectors_and_memory(
        config: Spec,
        vad: Arc<dyn VoiceActivation>,
        asr: Arc<dyn SpeechDecoder>,
        tts: Arc<dyn SpeechSynth>,
        llm: Arc<dyn ThinkingEngine>,
        audio_turn_detector: Option<Arc<dyn AudioTurnDetector>>,
        text_turn_detector: Option<Arc<dyn TextTurnDetector>>,
        memory: EngramHandle,
    ) -> Self {
        let config = Arc::new(config);
        let halt = Arc::new(Halt::new());

        // ── Input channel (PCM in from client) ────────────────────────────
        let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>(256);

        // ── Output channel (PCM out to client) ───────────────────────────
        let (output_tx, output_rx) = mpsc::channel::<Vec<u8>>(config.audio_out_queue_capacity);

        // ── Events channel (observability out to consumer) ───────────────
        let (events_tx, events_rx) = mpsc::unbounded_channel::<SessionEvent>();

        Self {
            config,
            vad,
            asr,
            tts,
            llm,
            audio_turn_detector,
            text_turn_detector,
            halt,
            memory,
            input_tx,
            output_rx,
            events_rx: Some(events_rx),
            events_tx: Some(events_tx),
            input_rx: Some(input_rx),
            output_tx: Some(output_tx),
            tasks: None,
        }
    }

    /// Awaken VESPER — spawn all pipeline stage tasks and begin processing.
    ///
    /// After calling this, push audio via `input_tx` and read output from `output_rx`.
    ///
    /// # Errors
    /// Returns `Err` if the session is already awake or the configuration is invalid.
    ///
    /// # Panics
    /// Panics if called a second time (the internal channels are consumed on first call).
    pub async fn awaken(&mut self) -> crate::error::VesperResult<()> {
        if self.tasks.is_some() {
            return Err(crate::error::Fault::StageError {
                stage: "NexusSession::awaken",
                detail: "already awake".into(),
            });
        }

        self.config.validate()?;

        info!(target: "nexus_session", "🤖 VESPER awakening...");

        // ── Consume stored channel endpoints ──────────────────────────────
        let input_rx = self.input_rx.take().expect("input_rx already consumed");
        let output_tx = self.output_tx.take().expect("output_tx already consumed");

        // ── Internal inter-stage channels ─────────────────────────────────

        // Stage 0 → 1+2: fixed VAD chunks
        let (vad_chunk_tx, vad_chunk_rx) =
            mpsc::channel::<Vec<u8>>(64);

        // Stage 1+2 → 3+4: speech segments (f32)
        let (speech_seg_tx, speech_seg_rx) =
            mpsc::channel::<Vec<f32>>(8);

        // Stage 3+4 → 7: user query handoff — a single shared slot with
        // latest-wins, lossless-merge semantics. Mirrors the reference
        // assistant's `Queue(maxsize=1)`: Scribe merges the accumulated
        // transcript into the slot, Oracle *takes* it when the gate fires.
        // Unlike the previous `mpsc(1) + try_send` (which silently dropped the
        // query into a local partial on a full slot under load, wedging the
        // pipeline), the slot is always overwritten with the full latest query
        // and the payload is consumed atomically with the `brain_notify` wake.
        let query_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        // Stage 3+4 → 5 (AND gate): ASR-done signal
        let (gate_asr_tx, gate_asr_rx) =
            watch::channel::<bool>(false);

        // Stage 1+2 → 5 (AND gate): timer-done signal
        // (pulse signals via the same watch used for silence timeout)
        // We use a dedicated watch here for explicit AND gate integration
        let (gate_timer_tx, gate_timer_rx) =
            watch::channel::<bool>(false);

        // Stage 1+2 → 5 (fast path): audio P(end-of-turn) signal
        let (audio_eou_tx, audio_eou_rx) = watch::channel::<f32>(0.0);

        // Stage 3+4 → 5 (fast path): text P(end-of-turn) signal
        let (text_eou_tx, text_eou_rx) = watch::channel::<f32>(0.0);

        // Stage 5 → 7: brain trigger (Notify)
        let brain_notify = Arc::new(Notify::new());

        // Stage 7 → 8: sentence text (bounded)
        let (text_tx, text_rx) =
            mpsc::channel::<String>(self.config.text_queue_capacity);

        // Stage 8 → 9: audio bytes (bounded — jitter buffer)
        let (audio_out_tx, audio_in_rx) =
            mpsc::channel::<Vec<u8>>(self.config.audio_out_queue_capacity);

        // ── Clone shared state for each task ──────────────────────────────
        let halt = self.halt.clone();
        let config = self.config.clone();
        let vad = self.vad.clone();
        let asr = self.asr.clone();
        let tts = self.tts.clone();
        let llm = self.llm.clone();
        let memory = self.memory.clone();
        let brain_notify_clone = brain_notify.clone();
        let audio_detector = self.audio_turn_detector.clone();
        let text_detector = self.text_turn_detector.clone();
        let events_tx = self.events_tx.clone();

        // Pre-resolve thresholds. The text detector's threshold is per-language
        // and resolved once at session start. If no text detector is configured
        // we set the threshold above 1.0 so the fast path can never satisfy it.
        let audio_threshold = config.audio_eou_threshold;
        let text_threshold = match &text_detector {
            Some(d) => d.threshold(&config.language),
            None => f32::INFINITY,
        };
        // Same trick for the audio side — guarantees fast path stays disabled
        // when no audio detector is wired in.
        let audio_threshold = if audio_detector.is_some() {
            audio_threshold
        } else {
            f32::INFINITY
        };

        // ── Spawn all stage tasks ──────────────────────────────────────────
        let mut tasks = JoinSet::new();

        // Stage 0 — Frame
        tasks.spawn(frame_loop(
            input_rx,
            vad_chunk_tx,
            halt.clone(),
            config.clone(),
        ));

        // Stage 1+2 — Pulse
        // NOTE: Pulse also fires the gate_timer signal after silence timeout.
        // We wrap it to also send gate_timer_tx when it flushes a speech segment.
        tasks.spawn({
            let halt = halt.clone();
            let config = config.clone();
            let audio_detector = audio_detector.clone();
            let audio_eou_tx = audio_eou_tx.clone();
            let events_tx = events_tx.clone();
            async move {
                pulse_with_verdict_timer(
                    vad_chunk_rx,
                    speech_seg_tx,
                    gate_timer_tx,
                    audio_detector,
                    audio_eou_tx,
                    halt,
                    vad,
                    config,
                    events_tx,
                )
                .await;
            }
        });

        // Stage 3+4 — Scribe
        tasks.spawn(scribe_loop(
            speech_seg_rx,
            query_slot.clone(),
            gate_asr_tx,
            text_detector.clone(),
            Some(text_eou_tx),
            halt.clone(),
            asr,
            config.clone(),
            events_tx.clone(),
        ));

        // Stage 5 — Verdict
        tasks.spawn(verdict_loop(
            gate_asr_rx,
            gate_timer_rx,
            audio_eou_rx,
            text_eou_rx,
            audio_threshold,
            text_threshold,
            brain_notify_clone,
            halt.clone(),
            events_tx.clone(),
        ));

        // Stage 7 — Oracle
        // memory handle is Clone — cheap to share into both task spawns
        tasks.spawn(oracle_loop(
            brain_notify,
            query_slot.clone(),
            text_tx,
            halt.clone(),
            llm,
            memory.clone(),
            config.clone(),
            events_tx.clone(),
        ));

        // Stage 8 — Chorus (coalescing deque + barge-in UnspokenThought capture)
        tasks.spawn(chorus_loop(
            text_rx,
            audio_out_tx,
            halt.clone(),
            tts,
            memory,
            config.clone(),
            events_tx.clone(),
        ));

        // Stage 9 — Echo
        tasks.spawn(echo_loop(
            audio_in_rx,
            output_tx,
            halt.clone(),
            events_tx.clone(),
        ));

        self.tasks = Some(tasks);

        // Publish the initial state. The consumer's event subscriber will
        // see Listening as the first event once awaken() returns.
        if let Some(tx) = &self.events_tx {
            let _ = tx.send(SessionEvent::State(Phase::Listening));
        }

        info!(target: "nexus_session", "✅ VESPER is fully awake — all 7 stage tasks running");
        Ok(())
    }

    /// Decommission VESPER — cancel all tasks and await their clean shutdown.
    ///
    /// After this call, `input_tx` and `output_rx` are inert.
    pub async fn decommission(mut self) {
        info!(target: "nexus_session", "🛑 Decommissioning VESPER...");
        self.halt.decommission();

        if let Some(mut tasks) = self.tasks.take() {
            while let Some(result) = tasks.join_next().await {
                if let Err(e) = result {
                    tracing::warn!(target: "nexus_session", "task panicked: {e:?}");
                }
            }
        }

        info!(target: "nexus_session", "💀 VESPER decommissioned — session ended");
    }

    /// Returns a reference to the shared [`Halt`] for external barge-in control.
    pub fn halt(&self) -> Arc<Halt> {
        self.halt.clone()
    }
}

// ── Pulse + Timer Gate Bridge ───────────────────────────────────────
//
// The `pulse_loop` flushes speech segments when silence times out.
// We need to simultaneously fire `gate_timer_tx = true` when that flush happens
// so the Verdict knows the timer has fired.
//
// We implement this as a thin wrapper that intercepts the speech_seg_tx sends
// by running pulse and watching for output.

#[allow(clippy::too_many_arguments)]
async fn pulse_with_verdict_timer(
    vad_chunk_rx: mpsc::Receiver<Vec<u8>>,
    speech_seg_tx_outer: mpsc::Sender<Vec<f32>>,
    gate_timer_tx: watch::Sender<bool>,
    audio_detector: Option<Arc<dyn AudioTurnDetector>>,
    audio_eou_tx: watch::Sender<f32>,
    halt: Arc<Halt>,
    vad: Arc<dyn VoiceActivation>,
    config: Arc<Spec>,
    events_tx: Option<SessionEventTx>,
) {
    // We intercept: run pulse with an internal channel, then forward
    // and simultaneously signal the gate_timer.
    let (inner_seg_tx, mut inner_seg_rx) = mpsc::channel::<Vec<f32>>(8);

    // Only thread the audio detector through if it's actually configured.
    // When unconfigured we leave the eou_tx alone (stays at 0.0, fast path
    // never triggers).
    let detector_for_loop = audio_detector;
    let eou_tx_for_loop = detector_for_loop.as_ref().map(|_| audio_eou_tx.clone());

    // Spawn pulse with the inner sender
    let cortex_handle = tokio::spawn(pulse_loop(
        vad_chunk_rx,
        inner_seg_tx,
        detector_for_loop,
        eou_tx_for_loop,
        halt.clone(),
        vad,
        config,
        events_tx.clone(),
    ));

    // Forward segments + fire timer gate
    loop {
        tokio::select! {
            biased;
            _ = halt.kill_switch.cancelled() => break,
            maybe_seg = inner_seg_rx.recv() => {
                match maybe_seg {
                    None => break,
                    Some(seg) => {
                        // Timer fired (silence timeout caused this flush).
                        //
                        // We deliberately do NOT immediately reset the timer
                        // signal to `false`. The gate's internal flag-reset
                        // (after it fires) handles re-arming. Sending true
                        // then immediately false here used to race the gate:
                        // the watch channel only retains the latest value,
                        // so by the time STT finished and `gate_asr_rx`
                        // flipped, `timer_done` had already been reset to
                        // false and the slow path could never fire.
                        let _ = gate_timer_tx.send(true);
                        if speech_seg_tx_outer.send(seg).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }

    cortex_handle.abort();
}
