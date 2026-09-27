//! TUI state and navigation. What is *valid* lives in `app_config`; the call
//! lifecycle lives in `call.rs`; the terminal loop in `run.rs`.

use std::collections::VecDeque;
use std::path::PathBuf;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::oneshot;

use crate::app_config::{AppConfig, Slot};
use crate::history::{CallRecord, HistoryStore};
use crate::session_runtime::SessionHandle;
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
    pub config: AppConfig,
    pub config_path: PathBuf,
    /// Set when the config file could not be loaded: the TUI still runs on
    /// defaults but never saves, so the user's file is left untouched.
    pub config_error: Option<String>,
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
    pub edit_buffer: Option<EditBuffer>,

    // ── Call ──
    pub session_handle: Option<SessionHandle>,
    pub session_state: Phase,
    pub call_record: Option<CallRecord>,
    pub call_assistant_buf: String,
    pub call_status_msg: String,
    /// Recent mic / speaker levels (newest last) for the waveforms.
    pub mic_wave: VecDeque<f32>,
    pub spk_wave: VecDeque<f32>,
    /// Streams calls to other platforms when `[observe] listen` is set.
    pub observe: Option<vesper_observe::Server>,
    /// First transcript line shown in the history detail view.
    pub detail_scroll: usize,

    // ── Loading ──
    /// The in-flight session build. Kept even after Esc, so a cancelled
    /// build is still torn down properly and a new one can't overlap it.
    pub loading_rx: Option<oneshot::Receiver<anyhow::Result<SessionHandle>>>,
    pub loading_cancelled: bool,
    pub loading_label: String,
    pub loading_tick: usize,
    pub loading_stack: String,
}

impl App {
    pub fn new(config_path: PathBuf) -> anyhow::Result<Self> {
        let (config, config_error) = match AppConfig::load(&config_path) {
            Ok(c) => (c, None),
            Err(e) => (AppConfig::default(), Some(format!("{e:#} — running on defaults; the file will not be overwritten"))),
        };
        let history = HistoryStore::open_default()?;
        let history_cache = history.list().unwrap_or_default();
        Ok(Self {
            call_status_msg: config_error.clone().unwrap_or_default(),
            config,
            config_path,
            config_error,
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
            edit_buffer: None,
            session_handle: None,
            session_state: Phase::Listening,
            call_record: None,
            call_assistant_buf: String::new(),
            mic_wave: VecDeque::from(vec![0.0; WAVE_HISTORY]),
            spk_wave: VecDeque::from(vec![0.0; WAVE_HISTORY]),
            observe: None,
            detail_scroll: 0,
            loading_rx: None,
            loading_cancelled: false,
            loading_label: String::new(),
            loading_tick: 0,
            loading_stack: String::new(),
        })
    }

    /// Persist the config (never over a file we failed to load).
    pub fn save_config(&mut self) {
        if !self.dirty || self.config_error.is_some() {
            return;
        }
        match self.config.save(&self.config_path) {
            Ok(()) => self.dirty = false,
            Err(e) => self.call_status_msg = format!("could not save config: {e:#}"),
        }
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
            Screen::Loading => {
                if key.code == KeyCode::Esc {
                    self.cancel_loading();
                }
            }
            Screen::Call => {
                let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
                if ctrl_c || key.code == KeyCode::Esc {
                    self.end_call(None);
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
                    let _ = self.history.delete(rec.id);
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
