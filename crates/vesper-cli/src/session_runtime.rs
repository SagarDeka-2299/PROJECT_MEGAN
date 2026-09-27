//! One live call: backends from the factory, a [`NexusSession`], and the
//! [`Duplex`] audio devices wired to its PCM channels. Pipeline logic stays in
//! the core; this file only composes.

use tokio::sync::{broadcast, watch};
use vesper::context::ContextEngine;
use vesper::{Director, NexusSession, Observer, SessionEvent, Snapshot, Stamped};

use crate::app_config::AppConfig;
use crate::audio::{Duplex, FileAudio, Levels};
use crate::factory;

/// A running call. `end()` shuts it down gracefully; dropping it also stops
/// everything (session kill switch, devices, worker threads).
pub struct SessionHandle {
    /// The call's observability feed (also handed to the WebSocket server).
    pub observer: Observer,
    pub events: broadcast::Receiver<Stamped>,
    pub snapshot: watch::Receiver<Snapshot>,
    /// Lets external agents steer the call (via the WebSocket server).
    pub director: Director,
    /// A turn judge is configured (early end of turn + fillers).
    pub judge_armed: bool,
    // Field order = drop order: the session stops before the devices close.
    session: Option<NexusSession>,
    audio: Audio,
}

/// Real devices, or `VESPER_MIC_FILE` for a headless run.
enum Audio {
    Devices(Duplex),
    File(FileAudio),
}

impl SessionHandle {
    /// Feed every session event through here: a barge-in flushes queued playback.
    pub fn observe(&self, ev: &SessionEvent) {
        if matches!(ev, SessionEvent::BargeIn) {
            match &self.audio {
                Audio::Devices(d) => d.flush(),
                Audio::File(f) => f.flush(),
            }
        }
    }

    pub fn levels(&self) -> Levels {
        match &self.audio {
            Audio::Devices(d) => d.levels(),
            Audio::File(f) => f.levels(),
        }
    }

    pub async fn end(mut self) {
        if let Some(s) = self.session.take() {
            s.decommission().await;
        }
    }
}

/// Validate, load every backend, start the session and open the devices.
pub async fn build_session(cfg: &AppConfig) -> anyhow::Result<SessionHandle> {
    let built = factory::build(cfg)?;
    let judge_armed = built.backends.turn_judge.is_some();
    let context = ContextEngine::spawn(cfg.context.clone(), built.summarizer)?;
    let mut spec = cfg.blueprint.clone();
    // The configured value is extra device delay; add this CLI's own speaker
    // buffering so the heard-prefix on barge-in matches what was audible.
    spec.output_latency_ms = spec.output_latency_ms.saturating_add(crate::audio::PLAYBACK_LATENCY_MS);
    let (input_rate, output_rate) = (spec.input_sample_rate_hz, spec.output_sample_rate_hz);
    let (session, io) = NexusSession::awaken(spec, built.backends, context)?;
    let audio = match std::env::var("VESPER_MIC_FILE") {
        Ok(files) if !files.is_empty() => Audio::File(FileAudio::start(&files, input_rate, output_rate, io.input_tx, io.output_rx)?),
        _ => Audio::Devices(Duplex::start(input_rate, output_rate, io.input_tx, io.output_rx)?),
    };
    let director = io.director.clone();
    let observer = Observer::spawn(io.events_rx);
    Ok(SessionHandle {
        events: observer.events(),
        snapshot: observer.snapshot(),
        observer,
        director,
        judge_armed,
        session: Some(session),
        audio,
    })
}
