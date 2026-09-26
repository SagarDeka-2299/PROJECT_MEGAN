//! Call lifecycle: build (off the UI thread) → live events → end.

use tokio::sync::oneshot;
use tracing::warn;
use vesper::{Phase, SessionEvent};

use crate::history::{CallRecord, Speaker};
use crate::session_runtime::{self, SessionHandle};
use crate::tui::app::{App, Screen, METER_WIDTH};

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
        self.loading_label = "Booting VESPER — loading models…".into();
        self.loading_stack = format!("stt={}  tts={}  llm={}  vad={}", c.stt.backend, c.tts.backend, c.llm.backend, c.vad.backend);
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
                self.lane_state = crate::tui::lanes::LaneState {
                    audio_eou_armed: handle.audio_eou_threshold.is_some(),
                    audio_eou_threshold: handle.audio_eou_threshold.unwrap_or(0.0),
                    text_eou_armed: handle.text_eou_threshold.is_some(),
                    text_eou_threshold: handle.text_eou_threshold.unwrap_or(0.0),
                    ..Default::default()
                };
                self.session_handle = Some(handle);
                let c = &self.config;
                self.call_record =
                    Some(CallRecord::new(c.stt.backend.clone(), c.tts.backend.clone(), c.llm.backend.clone(), c.vad.backend.clone()));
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
        self.lane_state.apply(&ev);
        match ev {
            SessionEvent::State(s) => {
                self.session_state = s;
                self.call_status_msg.clear();
            }
            SessionEvent::UserTranscript(t) => {
                if let Some(rec) = self.call_record.as_mut() {
                    rec.push(Speaker::User, t);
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
                self.call_status_msg = "(you interrupted VESPER)".into();
            }
            SessionEvent::Error(e) => self.call_status_msg = e,
            SessionEvent::ProviderFailover { slot, reason, .. } => {
                self.call_status_msg = format!("{slot} switched provider: {reason}");
            }
            SessionEvent::Fatal(e) => self.end_call(Some(format!("Call ended: {e}"))),
            _ => {}
        }
    }

    /// Sample the device levels (called on every UI tick during a call).
    pub fn tick_meters(&mut self) {
        let Some(h) = &self.session_handle else { return };
        let levels = h.levels();
        self.mic_level = levels.mic;
        if self.spk_meter.len() >= METER_WIDTH {
            self.spk_meter.pop_front();
        }
        self.spk_meter.push_back(((levels.speaker.min(0.3) / 0.3) * 100.0) as u64);
    }

    pub fn end_call(&mut self, reason: Option<String>) {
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
