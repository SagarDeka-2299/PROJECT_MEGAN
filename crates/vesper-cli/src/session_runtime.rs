//! One live call: backends from the factory, a [`NexusSession`], and the
//! [`Duplex`] audio devices wired to its PCM channels. Pipeline logic stays in
//! the core; this file only composes.

use vesper::context::ContextEngine;
use vesper::{NexusSession, SessionEvent, SessionEventRx};

use crate::app_config::AppConfig;
use crate::audio::{Duplex, Levels};
use crate::factory;

/// A running call. `end()` shuts it down gracefully; dropping it also stops
/// everything (session kill switch, devices, worker threads).
pub struct SessionHandle {
    pub events: SessionEventRx,
    /// A turn judge is configured (early end of turn + fillers).
    pub judge_armed: bool,
    // Field order = drop order: the session stops before the devices close.
    session: Option<NexusSession>,
    duplex: Duplex,
}

impl SessionHandle {
    /// Feed every session event through here: a barge-in flushes queued playback.
    pub fn observe(&self, ev: &SessionEvent) {
        if matches!(ev, SessionEvent::BargeIn) {
            self.duplex.flush();
        }
    }

    pub fn levels(&self) -> Levels {
        self.duplex.levels()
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
    let duplex = Duplex::start(input_rate, output_rate, io.input_tx, io.output_rx)?;
    Ok(SessionHandle {
        events: io.events_rx,
        judge_armed,
        session: Some(session),
        duplex,
    })
}
