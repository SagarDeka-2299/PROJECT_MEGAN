//! Calls, as the daemon reports them: starting → live (events, snapshots,
//! levels) → ended. The TUI only asks; `vesperd` runs the call.

use std::time::Instant;

use vesper::{Phase, SessionEvent, Snapshot};
use vesper_link::local::{FromDaemon, Origin, ToDaemon};
use vesper_link::route;

use crate::tui::app::{App, Screen, WAVE_HISTORY};

/// The live call (whoever started it).
pub struct LiveCall {
    pub origin: Origin,
    pub judge_armed: bool,
    pub snapshot: Snapshot,
    /// Call time (`t_ms`) when we joined, and when that was here.
    joined_at_ms: u64,
    joined: Instant,
}

impl LiveCall {
    /// Milliseconds since the call started.
    pub fn now_ms(&self) -> u64 {
        self.joined_at_ms + self.joined.elapsed().as_millis() as u64
    }
}

impl App {
    /// Enter: start a call on this machine's mic + speaker.
    pub fn start_call(&mut self) {
        if self.call.is_some() || self.screen == Screen::Loading {
            return;
        }
        self.save_config(); // the daemon starts from what it has saved
        self.daemon.send(ToDaemon::StartCall);
        self.show_loading(Origin::Local);
    }

    fn show_loading(&mut self, origin: Origin) {
        let c = &self.config;
        self.loading_label = match origin {
            Origin::Local => "Starting call".into(),
            Origin::Remote => "Starting a call from the web app".into(),
            Origin::Phone => "Starting a phone call".into(),
        };
        self.loading_stack = format!("{}  ·  {}  ·  {}", route(&c.stt.provider, &c.stt.model), route(&c.llm.provider, &c.llm.model), route(&c.tts.provider, &c.tts.model));
        self.loading_tick = 0;
        self.call_status_msg.clear();
        self.screen = Screen::Loading;
    }

    /// Esc while loading, or in a call: the daemon ends it (or cancels the
    /// start) and reports back with `call_ended`.
    pub fn end_call(&mut self) {
        self.daemon.send(ToDaemon::EndCall);
        self.call = None;
        self.screen = Screen::Home;
    }

    pub fn on_daemon(&mut self, msg: FromDaemon) {
        match msg {
            FromDaemon::Hello { .. } | FromDaemon::ConfigSaved => {}
            FromDaemon::Error { message } => {
                self.call_status_msg = message;
                if self.screen == Screen::Loading {
                    self.screen = Screen::Home;
                }
            }
            FromDaemon::CallStarting { origin } => {
                if self.screen != Screen::Loading {
                    self.show_loading(origin);
                }
            }
            FromDaemon::CallStarted { origin, judge_armed, t_ms, record } => {
                self.mic_wave.iter_mut().chain(self.spk_wave.iter_mut()).for_each(|v| *v = 0.0);
                self.call = Some(LiveCall { origin, judge_armed, snapshot: Snapshot::default(), joined_at_ms: t_ms, joined: Instant::now() });
                self.call_record = Some(*record);
                self.call_assistant_buf.clear();
                self.call_status_msg.clear();
                self.session_state = Phase::Listening;
                if self.edit_buffer.is_none() {
                    self.screen = Screen::Call;
                }
            }
            FromDaemon::Event(stamped) => self.on_session_event(stamped.event),
            FromDaemon::Snapshot { snapshot } => {
                if let Some(call) = &mut self.call {
                    call.snapshot = *snapshot;
                }
            }
            FromDaemon::Levels { mic, speaker } => {
                for (wave, level) in [(&mut self.mic_wave, mic), (&mut self.spk_wave, speaker)] {
                    if wave.len() >= WAVE_HISTORY {
                        wave.pop_front();
                    }
                    wave.push_back(level);
                }
            }
            FromDaemon::Voice { voice } => {
                // Keep our copy of the config in step (it is saved back on quit).
                self.config.vad.voiceprint = voice.voiceprint.clone();
                self.call_status_msg = if voice.enrolled {
                    format!("✅ Voice enrolled ({:.0} s) — from the next call only your voice starts turns and interrupts", voice.seconds)
                } else {
                    "Voice forgotten — the plain VAD hears everyone again".into()
                };
                self.voice = voice;
            }
            FromDaemon::CallEnded { reason, record } => {
                self.call = None;
                self.call_record = None;
                if let Some(rec) = record {
                    self.history_cache.insert(0, *rec);
                }
                self.call_status_msg = reason.unwrap_or_default();
                if matches!(self.screen, Screen::Call | Screen::Loading) {
                    self.screen = Screen::Home;
                }
            }
        }
    }

    fn on_session_event(&mut self, ev: SessionEvent) {
        if let Some(rec) = self.call_record.as_mut() {
            rec.apply(&ev);
        }
        match ev {
            SessionEvent::State(s) => {
                self.session_state = s;
                self.call_status_msg.clear();
            }
            SessionEvent::AssistantToken(t) => self.call_assistant_buf.push_str(&t),
            // Committed to the transcript (or cut off): keep only what is in progress.
            SessionEvent::UserTranscript(_) | SessionEvent::AssistantSentence(_) | SessionEvent::BargeIn => self.call_assistant_buf.clear(),
            _ => {}
        }
    }
}
