//! App state machine and top-level run loop.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tracing::{info, warn};

use crate::app_config::AppConfig;
use crate::session_runtime::{self, SessionEvent, SessionHandle, Phase};
use crate::history::{CallRecord, HistoryStore, Speaker};
use crate::tui::{input, screens, ui};

pub async fn run(config_path: PathBuf) -> Result<()> {
    // ── Terminal setup ──────────────────────────────────────────────────────
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // ── App state ───────────────────────────────────────────────────────────
    let mut app = App::new(config_path)?;
    let mut events = input::spawn_event_thread();

    // ── Main loop ───────────────────────────────────────────────────────────
    let result: Result<()> = loop {
        if let Err(e) = terminal.draw(|f| ui::draw(f, &mut app)) {
            break Err(e.into());
        }

        tokio::select! {
            biased;

            ev = events.recv() => {
                match ev {
                    Some(ev) => {
                        if let Err(e) = app.on_event(ev) { warn!("ui: {e:#}"); }
                    }
                    None => break Ok(()),
                }
            }

            Some(session_ev) = recv_session_event(app.session_handle.as_mut()) => {
                app.on_session_event(session_ev);
            }

            load_result = recv_loading(app.loading_rx.as_mut()) => {
                app.loading_rx = None;
                app.on_load_done(load_result);
            }

            _ = tokio::time::sleep(Duration::from_millis(120)) => {
                // Periodic redraw for the call waveform + loading spinner.
                if app.screen == Screen::Loading {
                    app.loading_tick = app.loading_tick.wrapping_add(1);
                }
            }
        }

        if app.should_quit {
            break Ok(());
        }
    };

    // ── Restore terminal ────────────────────────────────────────────────────
    disable_raw_mode().ok();
    execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
    terminal.show_cursor().ok();

    // Save config on exit if dirty.
    if app.dirty {
        if let Err(e) = app.config.save_toml(&app.config_path) {
            warn!("could not save config: {e:#}");
        } else {
            info!("config saved to {}", app.config_path.display());
        }
    }

    result
}

async fn recv_session_event(handle: Option<&mut SessionHandle>) -> Option<SessionEvent> {
    match handle {
        Some(h) => h.events.recv().await,
        None => futures::future::pending().await,
    }
}

async fn recv_loading(
    rx: Option<&mut tokio::sync::oneshot::Receiver<anyhow::Result<SessionHandle>>>,
) -> anyhow::Result<SessionHandle> {
    match rx {
        Some(rx) => match rx.await {
            Ok(r) => r,
            Err(_) => Err(anyhow::anyhow!("loading task cancelled")),
        },
        None => futures::future::pending().await,
    }
}

// ── App state ───────────────────────────────────────────────────────────────

pub struct App {
    pub config: AppConfig,
    pub config_path: PathBuf,
    pub dirty: bool,
    pub should_quit: bool,
    pub screen: Screen,

    pub history: HistoryStore,
    pub history_cache: Vec<CallRecord>,
    pub history_selected: usize,

    pub home_selected: usize,
    pub config_section_selected: usize,
    pub config_backend_selected: usize,
    pub config_field_selected: usize,
    /// Cursor into the active voice picker's row list.
    pub voice_picker_selected: usize,

    pub edit_buffer: Option<EditBuffer>,

    pub session_handle: Option<SessionHandle>,
    pub session_state: Phase,
    pub lane_state: crate::tui::lanes::LaneState,
    pub call_record: Option<CallRecord>,
    pub call_assistant_buf: String,
    pub call_status_msg: String,

    /// Receives the resolved backends + engine handle once the loading task
    /// (model extraction + device open) completes.
    pub loading_rx: Option<tokio::sync::oneshot::Receiver<anyhow::Result<SessionHandle>>>,
    pub loading_label: String,
    /// Frames a spinning indicator on the loading screen.
    pub loading_tick: usize,
    /// Snapshot of which backends are being loaded for the status display.
    pub loading_stack: String,
}

#[derive(Debug, Clone)]
pub enum EditTarget {
    Field { section: ConfigSection, backend: String, field: String },
    BlueprintField { field: String },
}

// `EditBuffer` lives in `crate::tui::edit` along with cursor + validation
// helpers; we just re-export it here so existing call sites work.
pub use super::edit::EditBuffer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Configure,
    ConfigureBackend,
    ConfigureFields,
    VoicePicker,
    Blueprint,
    History,
    HistoryDetail,
    Loading,
    Call,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSection {
    Stt,
    Tts,
    Llm,
    Vad,
    AudioTurn,
    TextTurn,
}

impl ConfigSection {
    pub const ALL: [ConfigSection; 6] = [
        ConfigSection::Stt,
        ConfigSection::Tts,
        ConfigSection::Llm,
        ConfigSection::Vad,
        ConfigSection::AudioTurn,
        ConfigSection::TextTurn,
    ];
    pub fn title(self) -> &'static str {
        match self {
            ConfigSection::Stt => "STT  (Speech → Text)",
            ConfigSection::Tts => "TTS  (Text → Speech)",
            ConfigSection::Llm => "LLM  (Brain)",
            ConfigSection::Vad => "VAD  (Voice activity)",
            ConfigSection::AudioTurn => "Audio turn detection",
            ConfigSection::TextTurn => "Text turn detection",
        }
    }
    pub fn backends(self) -> &'static [&'static str] {
        match self {
            ConfigSection::Stt => &["deepgram", "sensevoice", "whisper"],
            ConfigSection::Tts => &["deepgram", "elevenlabs", "supertonic", "kokoro"],
            ConfigSection::Llm => &["local", "openai", "gemini"],
            ConfigSection::Vad => &["earshot", "silero"],
            ConfigSection::AudioTurn => &["off", "smartv3"],
            ConfigSection::TextTurn => &["off", "livekit"],
        }
    }
}

impl App {
    pub fn new(config_path: PathBuf) -> Result<Self> {
        let config = AppConfig::from_toml_path(&config_path).unwrap_or_default();
        let history = HistoryStore::open_default()?;
        let history_cache = history.list().unwrap_or_default();
        Ok(Self {
            config,
            config_path,
            dirty: false,
            should_quit: false,
            screen: Screen::Home,

            history,
            history_cache,
            history_selected: 0,

            home_selected: 0,
            config_section_selected: 0,
            config_backend_selected: 0,
            config_field_selected: 0,
            voice_picker_selected: 0,

            edit_buffer: None,

            session_handle: None,
            session_state: Phase::Listening,
            lane_state: crate::tui::lanes::LaneState::default(),
            call_record: None,
            call_assistant_buf: String::new(),
            call_status_msg: String::new(),

            loading_rx: None,
            loading_label: String::new(),
            loading_tick: 0,
            loading_stack: String::new(),
        })
    }

    pub fn on_event(&mut self, ev: Event) -> Result<()> {
        let Event::Key(key) = ev else { return Ok(()) };
        if key.kind != KeyEventKind::Press { return Ok(()); }

        // Edit-buffer steals all input when active.
        if self.edit_buffer.is_some() {
            self.handle_edit_key(key);
            return Ok(());
        }

        match self.screen {
            Screen::Home => self.handle_home(key),
            Screen::Configure => self.handle_configure(key),
            Screen::ConfigureBackend => self.handle_configure_backend(key),
            Screen::ConfigureFields => self.handle_configure_fields(key),
            Screen::VoicePicker => self.handle_voice_picker(key),
            Screen::Blueprint => self.handle_blueprint(key),
            Screen::History => self.handle_history(key),
            Screen::HistoryDetail => self.handle_history_detail(key),
            Screen::Loading => {
                // Esc cancels in-progress load and returns to Home.
                if matches!(key.code, KeyCode::Esc) {
                    self.loading_rx = None;
                    self.loading_label.clear();
                    self.screen = Screen::Home;
                }
            }
            Screen::Call => self.handle_call(key),
        }
        Ok(())
    }

    pub fn on_session_event(&mut self, ev: SessionEvent) {
        // First update the per-stage lane state (handles VadFrame,
        // GateFired, AsrBusy, TtsActive, PlaybackQueued, Warn, etc.).
        // Returns true if the event was a "lane progress" update we
        // don't need to handle here further.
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
            SessionEvent::AssistantToken(t) => {
                self.call_assistant_buf.push_str(&t);
            }
            SessionEvent::AssistantSentence(s) => {
                if let Some(rec) = self.call_record.as_mut() {
                    // Concatenate the reply's sentences into one assistant line
                    // instead of one line per sentence.
                    rec.push_assistant_sentence(&s);
                }
                // The sentence is now committed to the transcript, so drop it
                // from the live token buffer — otherwise the same text shows
                // twice (once per committed sentence, once in the streaming
                // preview line). The buffer now only ever holds the current,
                // not-yet-finalised sentence.
                self.call_assistant_buf.clear();
            }
            SessionEvent::BargeIn => {
                // Cosmetic: clear the in-progress assistant line so the
                // transcript doesn't look like the half-spoken sentence
                // was actually delivered.
                self.call_assistant_buf.clear();
                self.call_status_msg = "(user interrupted VESPER)".into();
            }
            SessionEvent::Error(e) => {
                self.call_status_msg = e;
            }
            // Per-stage progress events — lane_state already absorbed them.
            SessionEvent::VadFrame { .. }
            | SessionEvent::SilenceCountdown { .. }
            | SessionEvent::AudioEou { .. }
            | SessionEvent::AudioEouArmed { .. }
            | SessionEvent::TextEou { .. }
            | SessionEvent::TextEouArmed { .. }
            | SessionEvent::AsrBusy(_)
            | SessionEvent::GateFired { .. }
            | SessionEvent::LlmStreaming(_)
            | SessionEvent::LlmTokenCount(_)
            | SessionEvent::TtsActive { .. }
            | SessionEvent::TtsSynthesized { .. }
            | SessionEvent::PlaybackQueued { .. }
            | SessionEvent::Warn(_) => {}
        }
    }

    fn handle_home(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.home_selected > 0 { self.home_selected -= 1; }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.home_selected < 4 { self.home_selected += 1; }
            }
            KeyCode::Enter => match self.home_selected {
                0 => self.start_call(),
                1 => self.screen = Screen::Configure,
                2 => self.screen = Screen::Blueprint,
                3 => {
                    self.history_cache = self.history.list().unwrap_or_default();
                    self.history_selected = 0;
                    self.screen = Screen::History;
                }
                4 => self.should_quit = true,
                _ => {}
            },
            _ => {}
        }
    }

    fn handle_configure(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Home,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.config_section_selected > 0 { self.config_section_selected -= 1; }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.config_section_selected + 1 < ConfigSection::ALL.len() {
                    self.config_section_selected += 1;
                }
            }
            KeyCode::Enter => {
                self.config_backend_selected = self.current_backend_idx();
                self.screen = Screen::ConfigureBackend;
            }
            _ => {}
        }
    }

    fn handle_configure_backend(&mut self, key: KeyEvent) {
        let section = self.current_section();
        let backends = section.backends();
        match key.code {
            KeyCode::Esc => {
                self.call_status_msg.clear();
                self.screen = Screen::Configure;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.config_backend_selected > 0 { self.config_backend_selected -= 1; }
                self.call_status_msg.clear();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.config_backend_selected + 1 < backends.len() {
                    self.config_backend_selected += 1;
                }
                self.call_status_msg.clear();
            }
            KeyCode::Char(' ') => {
                let chosen = backends[self.config_backend_selected].to_string();
                match self.validate_activate(section, &chosen) {
                    Ok(()) => {
                        screens::set_active_backend(self, section, &chosen);
                        self.dirty = true;
                        self.call_status_msg.clear();
                    }
                    Err(reason) => self.call_status_msg = reason,
                }
            }
            KeyCode::Enter => {
                let chosen = backends[self.config_backend_selected].to_string();
                screens::ensure_backend_initialized(self, section, &chosen);

                let fields = screens::fields_for(section, &chosen, &self.config);
                let validation = self.validate_activate(section, &chosen);

                match validation {
                    Ok(()) => {
                        screens::set_active_backend(self, section, &chosen);
                        self.dirty = true;
                        if fields.is_empty() {
                            // No internal settings — activation is the
                            // whole interaction. Stay on the backend
                            // picker so the user sees the new "active"
                            // mark, but surface a confirmation line.
                            self.call_status_msg =
                                format!("Activated {chosen} ({}).", section.title());
                        } else {
                            self.call_status_msg.clear();
                            self.config_field_selected = 0;
                            self.screen = Screen::ConfigureFields;
                        }
                    }
                    Err(reason) => {
                        if fields.is_empty() {
                            // Nothing the user can fix on a settings
                            // screen — leave them where they are.
                            self.call_status_msg = reason;
                        } else {
                            self.call_status_msg = format!(
                                "{reason} (fill fields below; activate with Space when ready)"
                            );
                            self.config_field_selected = 0;
                            self.screen = Screen::ConfigureFields;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_configure_fields(&mut self, key: KeyEvent) {
        let section = self.current_section();
        let backend = self.current_backend_name();
        let fields = screens::fields_for(section, &backend, &self.config);

        // Guard against an empty field list — possible if the TOML config
        // points the active backend at a section we no longer expose.
        if fields.is_empty() {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                self.screen = Screen::ConfigureBackend;
            }
            return;
        }
        // Cap any stale selection from a previous, larger field list.
        if self.config_field_selected >= fields.len() {
            self.config_field_selected = fields.len() - 1;
        }

        match key.code {
            KeyCode::Esc => self.screen = Screen::ConfigureBackend,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.config_field_selected > 0 { self.config_field_selected -= 1; }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.config_field_selected + 1 < fields.len() {
                    self.config_field_selected += 1;
                }
            }
            KeyCode::Enter => {
                let (name, current) = fields[self.config_field_selected].clone();
                // Intercept the `voice` row — route to the voice picker
                // instead of the free-form text editor.
                if name == "voice" {
                    self.open_voice_picker();
                    return;
                }
                // Strip masking when opening the editor for api-key fields so
                // the user sees / can edit the real value (rather than the
                // `••••••XXXX` preview).
                let real = screens::unmasked_field_value(
                    section, &backend, &name, &self.config
                );
                let kind = screens::field_kind(section, &backend, &name);
                let value = real.unwrap_or(current);
                self.edit_buffer = Some(EditBuffer::new(
                    format!("{} · {} · {}", section.title(), backend, name),
                    value,
                    EditTarget::Field {
                        section,
                        backend: backend.clone(),
                        field: name,
                    },
                    kind,
                ));
            }
            _ => {}
        }
    }

    /// Open the voice picker for the currently-active (section, backend).
    fn open_voice_picker(&mut self) {
        let section = self.current_section();
        let backend = self.current_backend_name();
        let presets = crate::tui::voice_catalog::presets(section, &backend);
        let custom = crate::tui::voice_catalog::supports_custom(section, &backend);
        let current = self.active_voice_id(section, &backend).unwrap_or_default();
        // Initial cursor → currently-selected voice (preset or custom),
        // falling back to the first preset.
        let mut idx = 0usize;
        for (i, p) in presets.iter().enumerate() {
            if p.id == current {
                idx = i;
                break;
            }
        }
        if custom && current == crate::tui::voice_catalog::CUSTOM_SENTINEL {
            idx = presets.len(); // the custom… row
        }
        self.voice_picker_selected = idx;
        self.screen = Screen::VoicePicker;
    }

    fn handle_voice_picker(&mut self, key: KeyEvent) {
        let section = self.current_section();
        let backend = self.current_backend_name();
        let presets = crate::tui::voice_catalog::presets(section, &backend);
        let custom = crate::tui::voice_catalog::supports_custom(section, &backend);
        let total = presets.len() + if custom { 1 } else { 0 };
        if total == 0 {
            self.screen = Screen::ConfigureFields;
            return;
        }
        if self.voice_picker_selected >= total {
            self.voice_picker_selected = total - 1;
        }

        match key.code {
            KeyCode::Esc => self.screen = Screen::ConfigureFields,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.voice_picker_selected > 0 { self.voice_picker_selected -= 1; }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.voice_picker_selected + 1 < total {
                    self.voice_picker_selected += 1;
                }
            }
            KeyCode::Enter => {
                let chosen_id = if self.voice_picker_selected < presets.len() {
                    presets[self.voice_picker_selected].id.to_string()
                } else {
                    crate::tui::voice_catalog::CUSTOM_SENTINEL.to_string()
                };
                self.set_active_voice_id(section, &backend, chosen_id);
                self.dirty = true;
                self.screen = Screen::ConfigureFields;
            }
            _ => {}
        }
    }

    /// Read the currently-stored `voice` id from the active TTS shadow.
    fn active_voice_id(&self, section: ConfigSection, backend: &str) -> Option<String> {
        match (section, backend) {
            (ConfigSection::Tts, "deepgram") => {
                self.config.tts.deepgram.as_ref().map(|d| d.voice.clone())
            }
            (ConfigSection::Tts, "elevenlabs") => {
                self.config.tts.elevenlabs.as_ref().map(|e| e.voice.clone())
            }
            (ConfigSection::Tts, "supertonic") => {
                self.config.tts.supertonic.as_ref().map(|s| s.voice.clone())
            }
            (ConfigSection::Tts, "kokoro") => {
                self.config.tts.kokoro.as_ref().map(|k| k.voice.clone())
            }
            _ => None,
        }
    }

    /// Write a new `voice` id into the active TTS shadow.
    fn set_active_voice_id(&mut self, section: ConfigSection, backend: &str, id: String) {
        match (section, backend) {
            (ConfigSection::Tts, "deepgram") => {
                if let Some(d) = self.config.tts.deepgram.as_mut() { d.voice = id; }
            }
            (ConfigSection::Tts, "elevenlabs") => {
                if let Some(e) = self.config.tts.elevenlabs.as_mut() { e.voice = id; }
            }
            (ConfigSection::Tts, "supertonic") => {
                if let Some(s) = self.config.tts.supertonic.as_mut() { s.voice = id; }
            }
            (ConfigSection::Tts, "kokoro") => {
                if let Some(k) = self.config.tts.kokoro.as_mut() { k.voice = id; }
            }
            _ => {}
        }
    }

    fn handle_blueprint(&mut self, key: KeyEvent) {
        let fields = screens::blueprint_fields(&self.config);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Home,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.config_field_selected > 0 { self.config_field_selected -= 1; }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.config_field_selected + 1 < fields.len() {
                    self.config_field_selected += 1;
                }
            }
            KeyCode::Enter => {
                let (name, current) = &fields[self.config_field_selected];
                let kind = screens::blueprint_field_kind(name);
                let value = screens::blueprint_full_value(&self.config, name)
                    .unwrap_or_else(|| current.clone());
                self.edit_buffer = Some(EditBuffer::new(
                    format!("Pipeline · {}", name),
                    value,
                    EditTarget::BlueprintField { field: name.clone() },
                    kind,
                ));
            }
            _ => {}
        }
    }

    fn handle_history(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Home,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.history_selected > 0 { self.history_selected -= 1; }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.history_selected + 1 < self.history_cache.len() {
                    self.history_selected += 1;
                }
            }
            KeyCode::Enter => {
                if !self.history_cache.is_empty() {
                    self.screen = Screen::HistoryDetail;
                }
            }
            KeyCode::Char('d') => {
                if let Some(rec) = self.history_cache.get(self.history_selected).cloned() {
                    let _ = self.history.delete(rec.id);
                    self.history_cache = self.history.list().unwrap_or_default();
                    if self.history_selected >= self.history_cache.len() {
                        self.history_selected = self.history_cache.len().saturating_sub(1);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_history_detail(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = Screen::History;
            }
            _ => {}
        }
    }

    fn handle_call(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.end_call();
            }
            KeyCode::Esc => self.end_call(),
            _ => {}
        }
    }

    fn handle_edit_key(&mut self, key: KeyEvent) {
        use crate::tui::edit::{apply, parse_action, Action};
        let Some(buf) = self.edit_buffer.as_mut() else { return; };

        let action = parse_action(key);
        match action {
            Action::Cancel => {
                self.edit_buffer = None;
            }
            Action::Commit => {
                // Validate. If invalid, keep the editor open and surface the
                // error so the user can fix it.
                if let Err(e) = buf.kind.validate(&buf.value) {
                    buf.error = Some(e);
                    return;
                }
                let buf = self.edit_buffer.take().unwrap();
                let value = buf.value.clone();
                match buf.commit {
                    EditTarget::Field { section, backend, field } => {
                        screens::commit_field(&mut self.config, section, &backend, &field, value);
                    }
                    EditTarget::BlueprintField { field } => {
                        screens::commit_blueprint_field(&mut self.config, &field, value);
                    }
                }
                self.dirty = true;
            }
            other => {
                apply(buf, other);
            }
        }
    }

    // ── Helpers ─────────────────────────────────────────────────────────────

    pub fn current_section(&self) -> ConfigSection {
        ConfigSection::ALL[self.config_section_selected.min(ConfigSection::ALL.len() - 1)]
    }

    pub fn current_backend_idx(&self) -> usize {
        let section = self.current_section();
        let active = self.active_backend(section);
        section.backends().iter().position(|b| *b == active).unwrap_or(0)
    }

    pub fn current_backend_name(&self) -> String {
        let section = self.current_section();
        let backends = section.backends();
        backends[self.config_backend_selected.min(backends.len() - 1)].to_string()
    }

    pub fn active_backend(&self, section: ConfigSection) -> &str {
        match section {
            ConfigSection::Stt => &self.config.stt.backend,
            ConfigSection::Tts => &self.config.tts.backend,
            ConfigSection::Llm => &self.config.llm.backend,
            ConfigSection::Vad => &self.config.vad.backend,
            // Turn detectors store "stub" internally; surface that as "off" in the UI.
            ConfigSection::AudioTurn => match self.config.audio_turn_detector.backend.as_str() {
                "stub" | "" => "off",
                other => other,
            },
            ConfigSection::TextTurn => match self.config.text_turn_detector.backend.as_str() {
                "stub" | "" => "off",
                other => other,
            },
        }
    }

    /// Returns `Err(reason)` if the backend the user is trying to activate
    /// requires additional configuration that's missing (e.g. Supertonic
    /// without a voice example).
    pub fn validate_activate(&self, section: ConfigSection, backend: &str) -> Result<(), String> {
        use crate::tui::voice_catalog::CUSTOM_SENTINEL;

        const AUDIO_EXTS: &[&str] =
            &["wav", "mp3", "flac", "m4a", "ogg", "opus", "aac", "aiff"];

        fn ext_of(p: &std::path::Path) -> String {
            p.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default()
        }

        match (section, backend) {
            // ── Supertonic ──
            (ConfigSection::Tts, "supertonic") => {
                let s = self
                    .config
                    .tts
                    .supertonic
                    .as_ref()
                    .ok_or_else(|| "Supertonic config missing".to_string())?;
                if s.voice != CUSTOM_SENTINEL {
                    return Ok(()); // preset — always activatable
                }
                let path = s.voice_example_path.trim();
                if path.is_empty() {
                    return Err(
                        "Supertonic 'custom' needs a voice_styles/*.json file — set voice_example_path or pick a preset.".into()
                    );
                }
                let p = std::path::Path::new(path);
                if !p.exists() {
                    return Err(format!("voice_example_path does not exist: {path}"));
                }
                let ext = ext_of(p);
                if AUDIO_EXTS.contains(&ext.as_str()) {
                    return Err(format!(
                        "Supertonic doesn't support raw-audio cloning yet — supply a `voice_styles/*.json` file or pick a preset (got .{ext})"
                    ));
                }
                if ext != "json" {
                    return Err(format!(
                        "Supertonic custom voice must be a `.json` style descriptor (got .{ext})"
                    ));
                }
                Ok(())
            }
            // ── ElevenLabs ──
            (ConfigSection::Tts, "elevenlabs") => {
                let e = self
                    .config
                    .tts
                    .elevenlabs
                    .as_ref()
                    .ok_or_else(|| "ElevenLabs config missing".to_string())?;
                if e.api_key.trim().is_empty() {
                    return Err("ElevenLabs needs an api_key.".into());
                }
                if e.voice != CUSTOM_SENTINEL {
                    return Ok(()); // preset id — always activatable
                }
                let path = e.voice_example_path.trim();
                if path.is_empty() {
                    return Err(
                        "ElevenLabs 'custom' needs an audio sample — set voice_example_path or pick a preset.".into()
                    );
                }
                let p = std::path::Path::new(path);
                if !p.exists() {
                    return Err(format!("voice_example_path does not exist: {path}"));
                }
                let ext = ext_of(p);
                if !AUDIO_EXTS.contains(&ext.as_str()) {
                    return Err(format!(
                        "ElevenLabs cloning needs an audio file (.wav/.mp3/.flac/.m4a/.ogg/.opus/.aac/.aiff), got .{ext}"
                    ));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    // ── Call lifecycle ──────────────────────────────────────────────────────

    fn start_call(&mut self) {
        if self.session_handle.is_some() { return; }

        // Always persist current config so spawned task can rely on disk-state.
        if self.dirty {
            let _ = self.config.save_toml(&self.config_path);
            self.dirty = false;
        }

        // The first time a heavy backend (Whisper / SenseVoice / Supertonic
        // / LiveKit) is constructed, it extracts ~hundreds of MB of model
        // weights from the binary to disk cache. We do that work on a
        // dedicated blocking thread so the TUI keeps drawing the loading
        // screen. The blocking thread spins up its own current-thread
        // Tokio runtime so NexusSession can `awaken().await` and the
        // session's spawned stage tasks have a runtime to run on for the
        // entire call lifetime.
        self.loading_label = "Booting VESPER — preparing models…".into();
        self.loading_stack = format!(
            "stt={}  tts={}  llm={}  vad={}",
            self.config.stt.backend,
            self.config.tts.backend,
            self.config.llm.backend,
            self.config.vad.backend,
        );
        self.loading_tick = 0;

        let cfg = self.config.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                session_runtime::build_session(&cfg)
            }));
            let result: anyhow::Result<SessionHandle> = match outcome {
                Ok(r) => r,
                Err(payload) => {
                    let msg = if let Some(s) = payload.downcast_ref::<&'static str>() {
                        (*s).to_string()
                    } else if let Some(s) = payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "(panic with non-string payload)".to_string()
                    };
                    tracing::error!(target: "megan_cli", panic = %msg, "session construction panicked");
                    Err(anyhow::anyhow!("panic during backend init: {msg}"))
                }
            };
            let _ = tx.send(result);
        });

        self.loading_rx = Some(rx);
        self.call_status_msg.clear();
        self.screen = Screen::Loading;
    }

    /// Called by the main loop when the loading future resolves.
    pub fn on_load_done(&mut self, result: anyhow::Result<SessionHandle>) {
        match result {
            Ok(handle) => {
                // Reset lane state for the new call (defaults all `armed`
                // flags + freshness clocks), then sync-prime the EOU lanes
                // from the handle's known-armed truth so the TUI never
                // shows "💤 off" when a real detector is configured. The
                // event pump still updates prob + threshold + freshness
                // when predictions arrive.
                self.lane_state = crate::tui::lanes::LaneState::default();
                self.lane_state.audio_eou_armed     = handle.audio_td_armed;
                self.lane_state.audio_eou_threshold = handle.audio_td_threshold;
                self.lane_state.text_eou_armed      = handle.text_td_armed;
                self.lane_state.text_eou_threshold  = handle.text_td_threshold;

                self.session_handle = Some(handle);
                self.call_record = Some(CallRecord::new(
                    self.config.stt.backend.clone(),
                    self.config.tts.backend.clone(),
                    self.config.llm.backend.clone(),
                    self.config.vad.backend.clone(),
                ));
                self.call_assistant_buf.clear();
                self.call_status_msg.clear();
                self.session_state = Phase::Listening;
                self.loading_label.clear();
                self.screen = Screen::Call;
            }
            Err(e) => {
                self.call_status_msg = format!("Cannot start call: {e:#}");
                self.loading_label.clear();
                self.screen = Screen::Home;
            }
        }
    }

    fn end_call(&mut self) {
        if let Some(handle) = self.session_handle.take() {
            // SessionHandle::end is async (it `decommission().await`s
            // the library session). Fire-and-forget here so the UI
            // returns to Home instantly; the teardown runs to completion
            // in the background.
            tokio::spawn(async move { handle.end().await; });
        }
        if let Some(mut rec) = self.call_record.take() {
            rec.ended_at = Some(chrono::Utc::now());
            if !rec.transcript.is_empty() {
                if let Err(e) = self.history.save(&rec) {
                    warn!("could not save history: {e:#}");
                }
            }
        }
        self.history_cache = self.history.list().unwrap_or_default();
        self.screen = Screen::Home;
    }
}
