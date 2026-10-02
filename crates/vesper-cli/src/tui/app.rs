//! TUI state and navigation. What is *valid* lives in `vesper_link::config`;
//! calls (run by `vesperd`) in `call.rs`; the terminal loop in `run.rs`.

use std::collections::VecDeque;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use vesper_link::config::{AppConfig, Slot};
use vesper_link::local::{FromDaemon, ToDaemon};
use vesper_link::CallRecord;

use crate::client::Daemon;
use crate::tui::call::LiveCall;
use crate::tui::edit::{self, EditBuffer};
use crate::tui::screens;
use vesper::Phase;

/// Level samples kept for the waveforms (one per UI tick, ~33 ms; two per
/// terminal column) — enough for a 256-column terminal.
pub const WAVE_HISTORY: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Configure,
    ConfigureBackend,
    ConfigureFields,
    Blueprint,
    History,
    HistoryDetail,
    Loading,
    Call,
}

#[derive(Debug, Clone)]
pub enum EditTarget {
    Field { slot: Slot, backend: String, field: String },
    Pipeline { key: String },
}

pub struct App {
    pub daemon: Daemon,
    /// A copy of the daemon's config: edited here, saved there.
    pub config: AppConfig,
    /// Set when the daemon could not load its config file: it runs on
    /// defaults and never saves over it.
    pub config_error: Option<String>,
    /// The daemon's remote door (web app), if open.
    pub remote: Option<String>,
    /// The enrolled voice (`e` records and enrolls it, `x` forgets it).
    pub voice: vesper_link::local::Voice,
    pub dirty: bool,
    pub should_quit: bool,
    pub screen: Screen,

    pub history_cache: Vec<CallRecord>,
    pub history_selected: usize,

    pub home_selected: usize,
    pub config_section_selected: usize,
    pub config_backend_selected: usize,
    pub config_field_selected: usize,
    pub edit_buffer: Option<EditBuffer>,

    // ── Call ──
    pub call: Option<LiveCall>,
    pub session_state: Phase,
    pub call_record: Option<CallRecord>,
    pub call_assistant_buf: String,
    pub call_status_msg: String,
    /// Recent mic / speaker levels (newest last) for the waveforms.
    pub mic_wave: VecDeque<f32>,
    pub spk_wave: VecDeque<f32>,
    /// First transcript line shown in the history detail view.
    pub detail_scroll: usize,

    // ── Loading ──
    pub loading_label: String,
    pub loading_tick: usize,
    pub loading_stack: String,
}

/// Enrollment recording length (the voiceprint needs at least 8 s).
pub const ENROLL_SECONDS: u32 = 10;

impl App {
    /// From the daemon's `hello`.
    pub fn new(daemon: Daemon, hello: FromDaemon) -> anyhow::Result<Self> {
        let FromDaemon::Hello { config, config_error, history, remote, voice } = hello else { anyhow::bail!("vesperd did not say hello") };
        let config_error = config_error.map(|e| format!("{e} — running on defaults; the file will not be overwritten"));
        Ok(Self {
            daemon,
            call_status_msg: config_error.clone().unwrap_or_default(),
            config: *config,
            config_error,
            remote,
            voice,
            dirty: false,
            should_quit: false,
            screen: Screen::Home,
            history_cache: history,
            history_selected: 0,
            home_selected: 0,
            config_section_selected: 0,
            config_backend_selected: 0,
            config_field_selected: 0,
            edit_buffer: None,
            call: None,
            session_state: Phase::Listening,
            call_record: None,
            call_assistant_buf: String::new(),
            mic_wave: VecDeque::from(vec![0.0; WAVE_HISTORY]),
            spk_wave: VecDeque::from(vec![0.0; WAVE_HISTORY]),
            detail_scroll: 0,
            loading_label: String::new(),
            loading_tick: 0,
            loading_stack: String::new(),
        })
    }

    /// Send the edited config to the daemon to save (it refuses to write
    /// over a file it failed to load, and says why).
    pub fn save_config(&mut self) {
        if !self.dirty || self.config_error.is_some() {
            return;
        }
        self.daemon.send(ToDaemon::SaveConfig { config: Box::new(self.config.clone()) });
        self.dirty = false;
    }

    pub fn on_event(&mut self, ev: Event) {
        let Event::Key(key) = ev else { return };
        if key.kind != KeyEventKind::Press {
            return;
        }
        if self.edit_buffer.is_some() {
            return self.handle_edit_key(key);
        }
        match self.screen {
            Screen::Home => self.handle_home(key),
            Screen::Configure => self.handle_configure(key),
            Screen::ConfigureBackend => self.handle_configure_backend(key),
            Screen::ConfigureFields => self.handle_configure_fields(key),
            Screen::Blueprint => self.handle_blueprint(key),
            Screen::History => self.handle_history(key),
            Screen::HistoryDetail => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => self.screen = Screen::History,
                KeyCode::Up | KeyCode::Char('k') => self.detail_scroll = self.detail_scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => self.detail_scroll += 1,
                KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(10),
                KeyCode::PageDown => self.detail_scroll += 10,
                _ => {}
            },
            Screen::Loading | Screen::Call => {
                let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
                if ctrl_c || key.code == KeyCode::Esc {
                    self.end_call();
                }
            }
        }
    }

    // ── Navigation ──────────────────────────────────────────────────────────

    fn handle_home(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.home_selected = self.home_selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.home_selected = (self.home_selected + 1).min(4),
            KeyCode::Char('e') => {
                self.save_config(); // the daemon saves the voiceprint into what it has
                self.call_status_msg = format!("🎙️  Recording your voice for {ENROLL_SECONDS} s — read anything aloud in your normal voice…");
                self.daemon.send(ToDaemon::EnrollVoice { seconds: ENROLL_SECONDS });
            }
            KeyCode::Char('x') if self.voice.enrolled => self.daemon.send(ToDaemon::ForgetVoice),
            KeyCode::Enter => match self.home_selected {
                0 => self.start_call(),
                1 => self.screen = Screen::Configure,
                2 => {
                    self.config_field_selected = 0;
                    self.screen = Screen::Blueprint;
                }
                3 => {
                    self.history_selected = 0;
                    self.screen = Screen::History;
                }
                _ => self.should_quit = true,
            },
            _ => {}
        }
    }

    fn handle_configure(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Home,
            KeyCode::Up | KeyCode::Char('k') => self.config_section_selected = self.config_section_selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.config_section_selected = (self.config_section_selected + 1).min(Slot::ALL.len() - 1)
            }
            KeyCode::Enter => {
                let slot = self.current_section();
                let active = self.config.active(slot).unwrap_or_default().to_string();
                self.config_backend_selected = slot.options(&self.config).iter().position(|o| *o == active).unwrap_or(0);
                self.screen = Screen::ConfigureBackend;
            }
            _ => {}
        }
    }

    fn handle_configure_backend(&mut self, key: KeyEvent) {
        let slot = self.current_section();
        let options = slot.options(&self.config);
        match key.code {
            KeyCode::Esc => {
                self.call_status_msg.clear();
                self.screen = Screen::Configure;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.config_backend_selected = self.config_backend_selected.saturating_sub(1);
                self.call_status_msg.clear();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.config_backend_selected = (self.config_backend_selected + 1).min(options.len().saturating_sub(1));
                self.call_status_msg.clear();
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let chosen = self.current_backend_name();
                let has_fields = !screens::fields_for(slot, &chosen, &self.config).is_empty();
                let open_fields = key.code == KeyCode::Enter && has_fields;
                if slot == Slot::Providers {
                    // Providers are edited, not activated.
                    if open_fields {
                        self.config_field_selected = 0;
                        self.screen = Screen::ConfigureFields;
                    }
                    return;
                }
                match self.config.check(slot, &chosen) {
                    Ok(()) => {
                        self.config.activate(slot, &chosen);
                        self.dirty = true;
                        self.call_status_msg = format!("Activated {chosen} for {}.", slot.title().split("  ").next().unwrap_or_default().to_lowercase());
                    }
                    Err(reason) if open_fields => {
                        self.call_status_msg = format!("{reason} — fill the fields, then activate with Space");
                    }
                    Err(reason) => self.call_status_msg = reason,
                }
                if open_fields {
                    self.config_field_selected = 0;
                    self.screen = Screen::ConfigureFields;
                }
            }
            _ => {}
        }
    }

    fn handle_configure_fields(&mut self, key: KeyEvent) {
        let slot = self.current_section();
        let backend = self.current_backend_name();
        let fields = screens::fields_for(slot, &backend, &self.config);
        if fields.is_empty() {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                self.screen = Screen::ConfigureBackend;
            }
            return;
        }
        self.config_field_selected = self.config_field_selected.min(fields.len() - 1);
        match key.code {
            KeyCode::Esc => self.screen = Screen::ConfigureBackend,
            KeyCode::Up | KeyCode::Char('k') => self.config_field_selected = self.config_field_selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.config_field_selected = (self.config_field_selected + 1).min(fields.len() - 1),
            KeyCode::Enter => {
                let (name, shown) = fields[self.config_field_selected].clone();
                let value = screens::raw_value(slot, &backend, &name, &self.config).unwrap_or(shown);
                self.edit_buffer = Some(EditBuffer::new(
                    format!("{} · {backend} · {name}", slot.title().split("  ").next().unwrap_or_default()),
                    value,
                    EditTarget::Field { slot, backend, field: name.clone() },
                    screens::field_kind(&name),
                ));
            }
            _ => {}
        }
    }

    fn handle_blueprint(&mut self, key: KeyEvent) {
        let fields = screens::pipeline_fields(&self.config);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Home,
            KeyCode::Up | KeyCode::Char('k') => self.config_field_selected = self.config_field_selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.config_field_selected = (self.config_field_selected + 1).min(fields.len() - 1),
            KeyCode::Enter => {
                let Some((key, _)) = fields.get(self.config_field_selected) else { return };
                self.edit_buffer = Some(EditBuffer::new(
                    format!("Pipeline · {key}"),
                    screens::pipeline_value(&self.config, key).unwrap_or_default(),
                    EditTarget::Pipeline { key: key.clone() },
                    screens::pipeline_kind(&self.config, key),
                ));
            }
            _ => {}
        }
    }

    fn handle_history(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Home,
            KeyCode::Up | KeyCode::Char('k') => self.history_selected = self.history_selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.history_selected = (self.history_selected + 1).min(self.history_cache.len().saturating_sub(1))
            }
            KeyCode::Enter if !self.history_cache.is_empty() => {
                self.detail_scroll = 0;
                self.screen = Screen::HistoryDetail;
            }
            KeyCode::Char('d') => {
                if let Some(rec) = self.history_cache.get(self.history_selected) {
                    self.daemon.send(ToDaemon::DeleteHistory { id: rec.id });
                    self.history_cache.remove(self.history_selected);
                    self.history_selected = self.history_selected.min(self.history_cache.len().saturating_sub(1));
                }
            }
            _ => {}
        }
    }

    fn handle_edit_key(&mut self, key: KeyEvent) {
        let Some(buf) = self.edit_buffer.as_mut() else { return };
        match edit::parse_action(key) {
            edit::Action::Cancel => self.edit_buffer = None,
            edit::Action::Commit => {
                if let Err(e) = buf.kind.validate(&buf.value) {
                    buf.error = Some(e);
                    return;
                }
                let result = match &buf.commit {
                    EditTarget::Field { slot, backend, field } => {
                        screens::commit_field(&mut self.config, *slot, backend, field, buf.value.clone())
                    }
                    EditTarget::Pipeline { key } => screens::commit_pipeline(&mut self.config, key, &buf.value),
                };
                match result {
                    Ok(()) => {
                        self.edit_buffer = None;
                        self.dirty = true;
                    }
                    Err(e) => buf.error = Some(e),
                }
            }
            other => {
                edit::apply(buf, other);
            }
        }
    }

    // ── Selection helpers (used by ui.rs) ──────────────────────────────────

    pub fn current_section(&self) -> Slot {
        Slot::ALL[self.config_section_selected.min(Slot::ALL.len() - 1)]
    }

    pub fn current_backend_name(&self) -> String {
        let options = self.current_section().options(&self.config);
        options.get(self.config_backend_selected.min(options.len().saturating_sub(1))).cloned().unwrap_or_default()
    }

    /// The active option of `slot` ("—" for Providers, which are only edited).
    pub fn active_backend(&self, slot: Slot) -> &str {
        self.config.active(slot).unwrap_or("—")
    }
}
