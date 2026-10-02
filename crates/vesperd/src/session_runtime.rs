//! One live call: backends from the factory, a [`NexusSession`], and its
//! audio — this machine's devices or the web app's browser — wired to its PCM
//! channels. Pipeline logic stays in the core; this file only composes.

use tokio::sync::{broadcast, mpsc};
use vesper::context::ContextEngine;
use vesper::traits::tag_guide;
use vesper::{Director, NexusSession, Observer, SessionEvent, Stamped};
use vesper_link::AppConfig;

use crate::audio::{BrowserAudio, Duplex, FileAudio, Meter, BROWSER_LATENCY_MS, PLAYBACK_LATENCY_MS};
use crate::factory;

/// Where a call's audio comes from and goes to.
pub enum AudioSource {
    /// This machine's mic + speaker (or `VESPER_MIC_FILE` for a headless run).
    Device,
    /// The web app's browser: its mic in, the reply out (i16 LE mono PCM).
    Browser { mic: mpsc::UnboundedReceiver<Vec<u8>>, speaker: mpsc::Sender<Vec<u8>> },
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
pub async fn build_session(cfg: &AppConfig, source: AudioSource, tracer: vesper::trace::Tracer) -> anyhow::Result<SessionHandle> {
    let built = factory::build(cfg, &vesper_http::Http::new(tracer)?)?;
    let judge_armed = built.backends.turn_judge.is_some();
    // Tell the LLM which audio tags the (primary) voice performs.
    let mut context_cfg = cfg.context.clone();
    let tts = &built.backends.tts[0];
    context_cfg.system_instruction.push_str(&tag_guide(tts.voice_tags(), tts.free_form_tags()));
    let context = ContextEngine::spawn(context_cfg, built.summarizer)?;
    let mut spec = cfg.blueprint.clone();
    // The configured value is extra device delay; add our own playback
    // buffering so the heard-prefix on barge-in matches what was audible.
    let buffering = match source {
        AudioSource::Device => PLAYBACK_LATENCY_MS,
        AudioSource::Browser { .. } => BROWSER_LATENCY_MS,
    };
    spec.output_latency_ms = spec.output_latency_ms.saturating_add(buffering);
    let rates = (spec.input_sample_rate_hz, spec.output_sample_rate_hz);
    let (session, io) = NexusSession::awaken(spec, built.backends, context)?;
    let audio = match source {
        AudioSource::Browser { mic, speaker } => Audio::Browser(BrowserAudio::start(mic, speaker, io.input_tx, io.output_rx)),
        AudioSource::Device => match std::env::var("VESPER_MIC_FILE") {
            Ok(files) if !files.is_empty() => Audio::File(FileAudio::start(&files, rates.0, rates.1, io.input_tx, io.output_rx)?),
            _ => Audio::Devices(Duplex::start(rates.0, rates.1, io.input_tx, io.output_rx)?),
        },
    };
    let observer = Observer::spawn(io.events_rx);
    Ok(SessionHandle { events: observer.events(), observer, director: io.director, judge_armed, rates, session: Some(session), audio })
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
