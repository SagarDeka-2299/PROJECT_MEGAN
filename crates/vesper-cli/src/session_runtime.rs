//! TUI-side runtime that drives [`vesper::NexusSession`].
//!
//! The TUI binds the session's `input_tx` / `output_rx` channels to two
//! pump tasks (mic / speaker) plus the cpal streams from `crate::audio_io`,
//! and consumes `events_rx` directly (no forwarder task in between).
//!
//! This runtime is **full-duplex**: the mic is always live, even while VESPER
//! is speaking. Barge-in via `Halt` fires whenever the library's VAD detects
//! user speech — including mid-TTS. To stop VESPER barging in on its *own*
//! speaker output, echo is cancelled by one of two build-time-selectable
//! engines (genuine user barge-in always survives):
//!
//! - **`aec-vpio`** (default, macOS): a single [`VoiceProcessingIO`] audio unit
//!   ([`crate::audio_vpio`]) owns mic + speaker and cancels internally.
//! - **`aec-webrtc`**: WebRTC AEC3 ([`crate::aec::EchoCanceller`]) filtering
//!   between the cpal pumps — the speaker pump feeds played audio as the
//!   far-end reference, the mic pump subtracts it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use anyhow::Context as _;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub use vesper::{SessionEvent, Phase};
use vesper::{EngramHandle, NexusSession};
use vesper::memory::config::EngramConfig;

use crate::app_config::AppConfig;

// Audio backend: with macOS VoiceProcessingIO (the `aec-vpio` default) a single
// VPIO unit owns mic + speaker and cancels internally. Otherwise (WebRTC AEC3,
// or no AEC) we use the two cpal streams from `audio_io`.
#[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
use crate::audio_io::{self, AudioCapture, AudioPlayback};
use crate::factory;
use crate::history::{CallRecord, Speaker};

/// Width of the rolling audio level history fed to the TUI sparkline.
pub const LEVEL_METER_WIDTH: usize = 96;

pub type LevelMeter = Arc<Mutex<VecDeque<u64>>>;

// In-pump echo canceller handle (WebRTC AEC3). Only the `aec-webrtc` build
// filters audio in the pumps; other builds keep the type (so pump signatures
// don't need cfg) but never construct it → always `None`.
#[cfg(feature = "aec-webrtc")]
type AecRef = Arc<crate::aec::EchoCanceller>;
#[cfg(not(feature = "aec-webrtc"))]
type AecRef = Arc<()>;

/// One running voice call. Drop to tear everything down.
pub struct SessionHandle {
    pub events: mpsc::UnboundedReceiver<SessionEvent>,
    pub level_meter: LevelMeter,

    // Sync-known EOU state — populated at session build time so the TUI
    // can prime its lane state the instant the call screen opens, without
    // waiting for the (race-prone) `AudioEouArmed` / `TextEouArmed` events
    // to flow through the async event pump. Each `*_armed` is true iff a
    // real (non-stub) detector was constructed by the factory.
    pub audio_td_armed: bool,
    pub audio_td_threshold: f32,
    pub text_td_armed: bool,
    pub text_td_threshold: f32,

    // Resources held for the call's lifetime. Drop order matters: the
    // audio streams stop first so cpal callbacks stop firing; then the
    // pump tasks see their channels closed and exit; then the session
    // is decommissioned cleanly.
    //
    // Note: `events` is the session's own unbounded mpsc receiver,
    // exposed directly. We used to forward through an extra `event_pump`
    // task — that task was a pure 1:1 mpsc → mpsc forwarder, adding only
    // a hop and a race surface, so it's gone.
    // macOS VPIO: one duplex unit replaces both cpal streams.
    #[cfg(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc")))]
    _voice: crate::audio_vpio::VoiceProcessor,
    // Everything else: separate cpal capture + playback streams.
    #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
    _capture: AudioCapture,
    #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
    _playback: AudioPlayback,
    mic_handle: Option<JoinHandle<()>>,
    spk_handle: Option<JoinHandle<()>>,
    // Listens for barge-in on the session's `Halt` and flushes queued playback
    // so VESPER stops speaking the instant the user interrupts.
    flush_handle: Option<JoinHandle<()>>,
    session: Option<NexusSession>,
}

impl SessionHandle {
    /// Tear the session down. Cancels stages, stops cpal, joins pumps.
    pub async fn end(mut self) {
        if let Some(s) = self.session.take() {
            s.decommission().await;
        }
        for h in [self.mic_handle.take(), self.spk_handle.take(), self.flush_handle.take()] {
            if let Some(h) = h { h.abort(); }
        }
    }
}

/// Build a [`SessionHandle`] from the application config. Heavy work
/// (model extraction, ONNX session creation, cpal stream opening) is the
/// caller's responsibility to wrap in `spawn_blocking`.
///
/// Returns `Ok` only after the session is fully `awaken`'d.
pub fn build_session(cfg: &AppConfig) -> anyhow::Result<SessionHandle> {
    // 1. Resolve backends via the existing factory.
    let resolved = factory::resolve(cfg)?;

    // Capture sync EOU-armed state from the resolved backends. This is the
    // truth — populated AT construction, not after async events propagate.
    // `audio_td_threshold` is the Spec value the pulse
    // will compare against. `text_td_threshold` is the detector's
    // per-language threshold; we leave it at 0.0 here as a sentinel — the
    // first `TextEou` event from scribe will refine it (its threshold
    // is cached per-language in scribe and embedded in every event).
    let audio_td_armed = resolved.audio_td.is_some();
    let text_td_armed  = resolved.text_td.is_some();
    let audio_td_threshold = if audio_td_armed { cfg.blueprint.audio_eou_threshold } else { 0.0 };
    let text_td_threshold  = 0.0;

    // 2. Seed Engram with the template-engine instruction slots.
    let memory_cfg = EngramConfig {
        system_instruction: pick_system_prompt(cfg),
        session_instruction: cfg.session.session_instruction.clone(),
        ..EngramConfig::default()
    };
    let memory = EngramHandle::spawn_void(memory_cfg);

    // 3. Construct the session with the pre-built memory.
    let mut session = NexusSession::with_turn_detectors_and_memory(
        cfg.blueprint.clone(),
        resolved.vad,
        resolved.stt,
        resolved.tts,
        resolved.llm,
        resolved.audio_td,
        resolved.text_td,
        memory,
    );
    let input_tx = session.input_tx.clone();
    let events_rx = session.events_rx.take().context("session events already taken")?;

    // 4. Awaken the session inside the current Tokio runtime.
    let rt = tokio::runtime::Handle::current();
    rt.block_on(session.awaken())?;

    // 5. Pull the output_rx out for the speaker-pump. `mpsc::Receiver`
    //    isn't `Clone`, so swap it with a dead receiver that nothing
    //    pushes to. The session keeps its sender alive internally for
    //    its stages, so the real receiver is still live.
    let (_dummy_tx, dummy_rx) = mpsc::channel::<Vec<u8>>(1);
    let output_rx = std::mem::replace(&mut session.output_rx, dummy_rx);

    // 6. Audio backend + pump plumbing.
    let input_rate = cfg.blueprint.input_sample_rate_hz;
    let (mic_chan_tx, mic_chan_rx) = mpsc::channel::<Vec<u8>>(64);
    let (spk_chan_tx, spk_chan_rx) = mpsc::channel::<Vec<u8>>(64);
    let level_meter: LevelMeter = Arc::new(Mutex::new(
        VecDeque::from(vec![0u64; LEVEL_METER_WIDTH]),
    ));

    // ── macOS VoiceProcessingIO (default `aec-vpio`): one duplex unit owns the
    //    mic + speaker and cancels echo internally — replacing both cpal streams.
    #[cfg(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc")))]
    let voice = crate::audio_vpio::start_voice_processing(
        input_rate,
        resolved.tts_sample_rate,
        mic_chan_tx,
        spk_chan_rx,
    )?;

    // ── Everything else (WebRTC AEC3, or no AEC): two separate cpal streams. ──
    #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
    let capture = audio_io::start_capture(input_rate, mic_chan_tx)?;
    #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
    let playback = audio_io::start_playback(resolved.tts_sample_rate, spk_chan_rx)?;

    // WebRTC AEC3 (opt-in) filters between the cpal pumps. Mic runs at
    // `input_rate`; the far-end reference (speaker feed) arrives at the TTS
    // rate. If init fails we run without it rather than killing the call.
    // VPIO / no-AEC builds use no in-pump filter (`None`).
    #[cfg(feature = "aec-webrtc")]
    let aec: Option<AecRef> = match crate::aec::EchoCanceller::new(input_rate, resolved.tts_sample_rate) {
        Ok(a) => {
            tracing::info!(target: "aec", input_rate, render_rate = resolved.tts_sample_rate, "🔇 WebRTC AEC3 echo cancellation enabled");
            Some(Arc::new(a))
        }
        Err(e) => {
            tracing::warn!(target: "aec", "AEC init failed — running without echo cancellation: {e:#}");
            None
        }
    };
    #[cfg(not(feature = "aec-webrtc"))]
    let aec: Option<AecRef> = None;

    let mic_handle = tokio::spawn(mic_pump(
        mic_chan_rx,
        input_tx,
        level_meter.clone(),
        aec.clone(),
    ));
    let spk_handle = tokio::spawn(speaker_pump(
        output_rx,
        spk_chan_tx,
        level_meter.clone(),
        aec.clone(),
    ));

    // 6b. Barge-in → playback flush. On interruption the session raises
    //     `Halt::barge_in`; forward that to the audio backend's flush flag so the
    //     already-synthesised audio queued in the speaker buffer is dropped and
    //     VESPER goes silent at once, instead of talking over the user until the
    //     buffer drains. (The backend never drops audio otherwise, so without
    //     this an interruption would still play out the rest of the reply.)
    #[cfg(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc")))]
    let playback_flush = voice.flush_flag();
    #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
    let playback_flush = playback.flush_flag();
    let halt = session.halt();
    let flush_handle = tokio::spawn(async move {
        loop {
            halt.barge_in.notified().await;
            playback_flush.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });

    // 7. Hand the session's own events receiver directly to the TUI.
    Ok(SessionHandle {
        events: events_rx,
        level_meter,
        audio_td_armed,
        audio_td_threshold,
        text_td_armed,
        text_td_threshold,
        #[cfg(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc")))]
        _voice: voice,
        #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
        _capture: capture,
        #[cfg(not(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc"))))]
        _playback: playback,
        mic_handle: Some(mic_handle),
        spk_handle: Some(spk_handle),
        flush_handle: Some(flush_handle),
        session: Some(session),
    })
}

fn pick_system_prompt(cfg: &AppConfig) -> String {
    match cfg.llm.backend.as_str() {
        "openai" => cfg
            .llm
            .openai
            .as_ref()
            .map(|o| o.system_prompt.clone())
            .unwrap_or_default(),
        "gemini" => cfg
            .llm
            .gemini
            .as_ref()
            .map(|g| g.system_prompt.clone())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

// ── Pumps ────────────────────────────────────────────────────────────────────

async fn mic_pump(
    mut mic_rx: mpsc::Receiver<Vec<u8>>,
    input_tx: mpsc::Sender<Vec<u8>>,
    meter: LevelMeter,
    aec: Option<AecRef>,
) {
    while let Some(bytes) = mic_rx.recv().await {
        // WebRTC build only: echo-cancel against VESPER's playback before
        // anything downstream sees the mic (buffers into 10 ms frames, so a
        // call may return fewer/zero bytes). VPIO cancels in the OS unit and
        // no-AEC builds pass through.
        #[cfg(feature = "aec-webrtc")]
        let bytes = match &aec {
            Some(a) => a.process_capture(&bytes),
            None => bytes,
        };
        #[cfg(not(feature = "aec-webrtc"))]
        let _ = &aec;

        if bytes.is_empty() {
            continue;
        }
        push_level_meter(&meter, &bytes);
        if input_tx.send(bytes).await.is_err() {
            break;
        }
    }
}

async fn speaker_pump(
    mut output_rx: mpsc::Receiver<Vec<u8>>,
    spk_tx: mpsc::Sender<Vec<u8>>,
    meter: LevelMeter,
    aec: Option<AecRef>,
) {
    while let Some(bytes) = output_rx.recv().await {
        // WebRTC build only: feed the about-to-be-played audio to the AEC as
        // the far-end reference. The original bytes still play unchanged.
        #[cfg(feature = "aec-webrtc")]
        if let Some(a) = &aec {
            a.process_render(&bytes);
        }
        #[cfg(not(feature = "aec-webrtc"))]
        let _ = &aec;

        push_level_meter(&meter, &bytes);
        if spk_tx.send(bytes).await.is_err() {
            break;
        }
    }
}

fn push_level_meter(meter: &LevelMeter, bytes: &[u8]) {
    // Compute the RMS of the i16 LE chunk in [0..100] and append.
    let mut sum_sq: f64 = 0.0;
    let mut n: u64 = 0;
    for pair in bytes.chunks_exact(2) {
        let v = i16::from_le_bytes([pair[0], pair[1]]) as f64 / 32768.0;
        sum_sq += v * v;
        n += 1;
    }
    if n == 0 { return; }
    let rms = (sum_sq / n as f64).sqrt();
    let bin = ((rms.min(0.3) / 0.3) * 100.0).clamp(0.0, 100.0) as u64;
    if let Ok(mut g) = meter.lock() {
        if g.len() >= LEVEL_METER_WIDTH { g.pop_front(); }
        g.push_back(bin);
    }
}

// Tiny helper so TUI code can append both User and Assistant lines to
// the call record from a single event handler.
pub fn record_event(rec: &mut CallRecord, ev: &SessionEvent) {
    match ev {
        SessionEvent::UserTranscript(t) => rec.push(Speaker::User, t.clone()),
        SessionEvent::AssistantSentence(s) => rec.push_assistant_sentence(s),
        _ => {}
    }
}
