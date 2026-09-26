//! One live call: backends from the factory, a [`NexusSession`], and the
//! [`Duplex`] audio devices wired to its PCM channels. Pipeline logic stays in
//! the core; this file only composes.

use vesper::memory::EngramHandle;
use vesper::{NexusSession, SessionEvent, SessionEventRx};

use crate::app_config::AppConfig;
use crate::audio::{Duplex, Levels};
use crate::factory;

/// A running call. `end()` shuts it down gracefully; dropping it also stops
/// everything (session kill switch, devices, worker threads).
pub struct SessionHandle {
    pub events: SessionEventRx,
    /// Configured end-of-turn detector thresholds (`None` = detector off).
    pub audio_eou_threshold: Option<f32>,
    pub text_eou_threshold: Option<f32>,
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
    let built = factory::build(cfg).await?;
    let memory = EngramHandle::spawn(cfg.memory.clone(), built.summarizer)?;
    let mut spec = cfg.blueprint.clone();
    // The configured value is extra device delay; add this CLI's own speaker
    // buffering so the heard-prefix on barge-in matches what was audible.
    spec.output_latency_ms = spec.output_latency_ms.saturating_add(crate::audio::PLAYBACK_LATENCY_MS);
    let (input_rate, output_rate) = (spec.input_sample_rate_hz, spec.output_sample_rate_hz);
    let (session, io) = NexusSession::awaken(spec, built.backends, memory)?;
    let duplex = Duplex::start(input_rate, output_rate, io.input_tx, io.output_rx)?;
    Ok(SessionHandle {
        events: io.events_rx,
        audio_eou_threshold: built.audio_eou_threshold,
        text_eou_threshold: built.text_eou_threshold,
        session: Some(session),
        duplex,
    })
}
