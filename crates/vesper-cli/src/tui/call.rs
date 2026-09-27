//! Call lifecycle: build (off the UI thread) → live events → end.

use tokio::sync::oneshot;
use tracing::warn;
use vesper::{InsertKind, Phase, SessionEvent};

use crate::history::{CallRecord, Speaker};
use crate::session_runtime::{self, SessionHandle};
use crate::tui::app::{App, Screen, WAVE_HISTORY};

impl App {
    pub fn start_call(&mut self) {
        if self.session_handle.is_some() {
            return;
        }
        if self.loading_rx.is_some() {
            self.call_status_msg = "The previous start is still shutting down — try again in a moment.".into();
            return;
        }
        if let Err(e) = self.config.validate() {
            self.call_status_msg = format!("Cannot start call: {e:#}");
            return;
        }
        self.save_config();

        let cfg = self.config.clone();
        let (tx, rx) = oneshot::channel();
        // Model loading is heavy and synchronous: run it on a blocking thread
        // that drives the async build on the shared runtime.
        let rt = tokio::runtime::Handle::current();
        // Opening the audio device and loading Silero block: keep them off the UI loop.
        tokio::task::spawn_blocking(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rt.block_on(session_runtime::build_session(&cfg))
            }));
            let result = outcome.unwrap_or_else(|p| {
                let msg = p
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "non-string panic".into());
                tracing::error!(target: "vesper_cli", %msg, "session build panicked");
                Err(anyhow::anyhow!("panic during backend init: {msg}"))
            });
            let _ = tx.send(result);
        });

        let c = &self.config;
        self.loading_label = "Starting call".into();
        self.loading_stack = format!("{}  ·  {}  ·  {}", route(&c.stt.provider, &c.stt.model), route(&c.llm.provider, &c.llm.model), route(&c.tts.provider, &c.tts.model));
        self.loading_tick = 0;
        self.loading_cancelled = false;
        self.loading_rx = Some(rx);
        self.call_status_msg.clear();
        self.screen = Screen::Loading;
    }

    /// Esc while loading: return to Home now; the build finishes in the
    /// background and is torn down as soon as it arrives.
    pub fn cancel_loading(&mut self) {
        self.loading_cancelled = true;
        self.loading_label.clear();
        self.screen = Screen::Home;
    }

    pub fn on_load_done(&mut self, result: anyhow::Result<SessionHandle>) {
        self.loading_rx = None;
        self.loading_label.clear();
        if std::mem::take(&mut self.loading_cancelled) {
            if let Ok(handle) = result {
                tokio::spawn(handle.end());
            }
            return;
        }
        match result {
            Ok(handle) => {
                if let Some(server) = &self.observe {
                    server.attach(handle.observer.clone(), handle.director.clone());
                }
                self.mic_wave.iter_mut().chain(self.spk_wave.iter_mut()).for_each(|v| *v = 0.0);
                self.session_handle = Some(handle);
                let c = &self.config;
                self.call_record = Some(CallRecord::new(
                    route(&c.stt.provider, &c.stt.model),
                    route(&c.tts.provider, &c.tts.model),
                    route(&c.llm.provider, &c.llm.model),
                    c.vad.backend.clone(),
                ));
                self.call_assistant_buf.clear();
                self.call_status_msg.clear();
                self.session_state = Phase::Listening;
                self.screen = Screen::Call;
            }
            Err(e) => {
                self.call_status_msg = format!("Cannot start call: {e:#}");
                self.screen = Screen::Home;
            }
        }
    }

    pub fn on_session_event(&mut self, ev: SessionEvent) {
        if let Some(h) = &self.session_handle {
            h.observe(&ev); // barge-in → flush the speaker at once
        }
        match ev {
            SessionEvent::State(s) => {
                self.session_state = s;
                self.call_status_msg.clear();
            }
            SessionEvent::UserTranscript(t) => {
                if let Some(rec) = self.call_record.as_mut() {
                    rec.push_user_segment(&t);
                }
                self.call_assistant_buf.clear();
            }
            SessionEvent::AssistantToken(t) => self.call_assistant_buf.push_str(&t),
            SessionEvent::AssistantSentence(s) => {
                if let Some(rec) = self.call_record.as_mut() {
                    rec.push_assistant_sentence(&s);
                }
                // Committed to the transcript: keep only the in-progress sentence live.
                self.call_assistant_buf.clear();
            }
            SessionEvent::BargeIn => {
                self.call_assistant_buf.clear();
                if let Some(rec) = self.call_record.as_mut() {
                    rec.mark_interrupted();
                }
            }
            // The external agent's moves read as lines of their own.
            SessionEvent::InsertStarted { kind, text } => {
                if let Some(rec) = self.call_record.as_mut() {
                    rec.push(Speaker::Agent, match kind {
                        InsertKind::Event => format!("event · {text}"),
                        InsertKind::Speech => "inserted speech".into(),
                        InsertKind::Sound => "inserted sound".into(),
                    });
                }
            }
            SessionEvent::AgentInterrupt => {
                if let Some(rec) = self.call_record.as_mut() {
                    rec.push(Speaker::Agent, "interrupt".into());
                }
            }
            SessionEvent::Fatal(e) => self.end_call(Some(format!("Call ended: {e}"))),
            _ => {}
        }
    }

    /// Sample the device levels (called on every UI tick during a call).
    pub fn tick_meters(&mut self) {
        let Some(h) = &self.session_handle else { return };
        let levels = h.levels();
        for (wave, level) in [(&mut self.mic_wave, levels.mic), (&mut self.spk_wave, levels.speaker)] {
            if wave.len() >= WAVE_HISTORY {
                wave.pop_front();
            }
            wave.push_back(level);
        }
    }

    pub fn end_call(&mut self, reason: Option<String>) {
        if let Some(server) = &self.observe {
            server.detach();
        }
        if let Some(handle) = self.session_handle.take() {
            tokio::spawn(handle.end()); // graceful teardown off the UI loop
        }
        if let Some(mut rec) = self.call_record.take() {
            rec.ended_at = Some(chrono::Utc::now());
            if !rec.transcript.is_empty() {
                self.history_cache.insert(0, rec.clone());
                let store = self.history.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = store.save(&rec) {
                        warn!(target: "vesper_cli", "could not save history: {e:#}");
                    }
                });
            }
        }
        self.call_status_msg = reason.unwrap_or_default();
        self.screen = Screen::Home;
    }
}

/// `provider:model`, as shown in the UI and saved in history.
pub fn route(provider: &str, model: &str) -> String {
    format!("{provider}:{model}")
}
