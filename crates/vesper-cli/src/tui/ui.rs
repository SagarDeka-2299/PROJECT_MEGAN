//! Drawing: one function per screen, all on the shared [`theme::chrome`].
//! The live call screen is in [`call_view`](crate::tui::call_view).

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;

use vesper_link::config::Slot;
use vesper_link::route;
use crate::tui::app::{App, Screen};
use crate::tui::call_view;
use crate::tui::screens;
use crate::tui::theme::{self, bold, fg, fit, selected, ACCENT, DANGER, ELEVATED, HAIRLINE, MUTE, SUCCESS, TEXT};

pub fn draw(f: &mut Frame, app: &mut App) {
    match app.screen {
        Screen::Home => draw_home(f, app),
        Screen::Configure => draw_configure(f, app),
        Screen::ConfigureBackend => draw_configure_backend(f, app),
        Screen::ConfigureFields => draw_configure_fields(f, app),
        Screen::Blueprint => draw_blueprint(f, app),
        Screen::History => draw_history(f, app),
        Screen::HistoryDetail => draw_history_detail(f, app),
        Screen::Loading => draw_loading(f, app),
        Screen::Call => call_view::draw(f, app),
    }
    if app.edit_buffer.is_some() {
        draw_edit_overlay(f, app);
    }
}

/// `app.call_status_msg` as a status line (errors in red).
fn status(app: &App) -> Option<(&str, ratatui::style::Color)> {
    (!app.call_status_msg.is_empty()).then(|| {
        let ok = app.call_status_msg.starts_with("Activated");
        (app.call_status_msg.as_str(), if ok { SUCCESS } else { DANGER })
    })
}

/// A selectable list whose selected row stays in view.
fn menu(f: &mut Frame, area: Rect, rows: Vec<Line<'static>>, selected_row: usize) {
    let items: Vec<ListItem> = rows.into_iter().map(ListItem::new).collect();
    let list = List::new(items).highlight_style(selected()).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(selected_row));
    f.render_stateful_widget(list, area, &mut state);
}

/// Two columns: a muted key and a value.
fn kv(key: &str, key_w: usize, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{key:<key_w$}"), fg(MUTE)), Span::styled(value.into(), fg(TEXT))])
}

// ── Home ────────────────────────────────────────────────────────────────────

const HOME_MENU: [&str; 5] = ["start call", "configure backends", "pipeline settings", "call history", "quit"];

fn draw_home(f: &mut Frame, app: &mut App) {
    let hints = if app.voice.enrolled {
        theme::keys(&[("↑↓", "move"), ("enter", "select"), ("e", "re-enroll voice"), ("x", "forget voice"), ("q", "quit")])
    } else {
        theme::keys(&[("↑↓", "move"), ("enter", "select"), ("e", "enroll voice"), ("q", "quit")])
    };
    let body = theme::chrome(f, "", Line::default(), status(app), hints);
    let c = &app.config;

    let mut stack = vec![
        kv("stt", 10, route(&c.stt.provider, &c.stt.model)),
        kv("judge", 10, if c.judge.enabled { route(&c.judge.provider, &c.judge.model) } else { "off · silence timer only".into() }),
        kv("llm", 10, with_fallbacks(route(&c.llm.provider, &c.llm.model), c.llm.fallbacks.len())),
        kv("tts", 10, with_fallbacks(format!("{} · {}", route(&c.tts.provider, &c.tts.model), c.tts.voice), c.tts.fallbacks.len())),
        kv("vad", 10, if app.voice.enrolled { format!("voice gate · your voice only ({:.0} s enrolled)", app.voice.seconds) } else { format!("{} · on-device", c.vad.backend) }),
    ];
    if c.cache.enabled {
        stack.push(kv("cache", 10, format!("{} · semantic", route(&c.cache.provider, &c.cache.model))));
    }
    if let Some(addr) = &app.remote {
        stack.push(kv("remote", 10, format!("ws://{addr} · web app")));
    }
    let [stack_area, _, menu_area] = Layout::vertical([Constraint::Length(stack.len() as u16), Constraint::Length(1), Constraint::Min(0)]).areas(body);
    f.render_widget(Paragraph::new(stack), stack_area);
    let rows = HOME_MENU.iter().map(|m| Line::from(Span::styled(m.to_string(), fg(TEXT)))).collect();
    menu(f, menu_area, rows, app.home_selected);
}

fn with_fallbacks(primary: String, n: usize) -> String {
    match n {
        0 => primary,
        n => format!("{primary}  +{n} fallback{}", if n == 1 { "" } else { "s" }),
    }
}

// ── Configure ───────────────────────────────────────────────────────────────

fn draw_configure(f: &mut Frame, app: &mut App) {
    let hints = theme::keys(&[("↑↓", "move"), ("enter", "open"), ("esc", "back")]);
    let body = theme::chrome(f, "configure", Line::default(), status(app), hints);
    let rows = Slot::ALL
        .iter()
        .map(|slot| {
            let (name, what) = slot.title().split_once("  ").unwrap_or((slot.title(), ""));
            Line::from(vec![
                Span::styled(format!("{name:<12}"), fg(TEXT)),
                Span::styled(format!("{:<24}", app.active_backend(*slot)), fg(ACCENT)),
                Span::styled(what.trim().to_string(), fg(MUTE)),
            ])
        })
        .collect();
    menu(f, body, rows, app.config_section_selected);
}

fn draw_configure_backend(f: &mut Frame, app: &mut App) {
    let slot = app.current_section();
    let hints = if slot == Slot::Providers {
        theme::keys(&[("↑↓", "move"), ("enter", "edit"), ("esc", "back")])
    } else {
        theme::keys(&[("↑↓", "move"), ("space", "use"), ("enter", "use + edit"), ("esc", "back")])
    };
    let title = format!("configure  /  {}", slot.title().split("  ").next().unwrap_or_default().to_lowercase());
    let body = theme::chrome(f, &title, Line::default(), status(app), hints);
    let active = app.active_backend(slot).to_string();
    let rows = slot
        .options(&app.config)
        .into_iter()
        .map(|name| {
            let on = name == active;
            let mark = if slot == Slot::Providers { "" } else if on { "[x] " } else { "[ ] " };
            Line::from(vec![Span::styled(mark, fg(if on { ACCENT } else { MUTE })), Span::styled(name, fg(TEXT))])
        })
        .collect();
    menu(f, body, rows, app.config_backend_selected);
}

fn draw_configure_fields(f: &mut Frame, app: &mut App) {
    let slot = app.current_section();
    let backend = app.current_backend_name();
    let hints = theme::keys(&[("↑↓", "move"), ("enter", "edit"), ("esc", "back")]);
    let title = format!("configure  /  {}  /  {backend}", slot.title().split("  ").next().unwrap_or_default().to_lowercase());
    let body = theme::chrome(f, &title, Line::default(), status(app), hints);
    let fields = screens::fields_for(slot, &backend, &app.config);
    if fields.is_empty() {
        f.render_widget(Paragraph::new(Span::styled("Nothing to edit here.", fg(MUTE))), body);
        return;
    }
    let value_w = (body.width as usize).saturating_sub(22);
    let rows = fields.into_iter().map(|(k, v)| kv(&k, 20, fit(&v, value_w))).collect();
    menu(f, body, rows, app.config_field_selected);
}

fn draw_blueprint(f: &mut Frame, app: &mut App) {
    let hints = theme::keys(&[("↑↓", "move"), ("enter", "edit"), ("esc", "back")]);
    let body = theme::chrome(f, "pipeline settings", Line::from(Span::styled("system prompt · context · timing · resilience", fg(MUTE))), status(app), hints);
    let fields = screens::pipeline_fields(&app.config);
    let key_w = fields.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0).min(40) + 2;
    let value_w = (body.width as usize).saturating_sub(key_w + 2);
    let rows = fields.into_iter().map(|(k, v)| kv(&k, key_w, fit(&v.replace('\n', " "), value_w))).collect();
    menu(f, body, rows, app.config_field_selected);
}

// ── History ─────────────────────────────────────────────────────────────────

fn draw_history(f: &mut Frame, app: &mut App) {
    let hints = theme::keys(&[("↑↓", "move"), ("enter", "open"), ("d", "delete"), ("esc", "back")]);
    let right = Line::from(Span::styled(format!("{} calls", app.history_cache.len()), fg(MUTE)));
    let body = theme::chrome(f, "call history", right, status(app), hints);
    if app.history_cache.is_empty() {
        f.render_widget(Paragraph::new(Span::styled("No calls yet. Start one from the home screen.", fg(MUTE))), body);
        return;
    }
    let w = body.width as usize;
    let rows = app.history_cache.iter().map(|rec| Line::from(Span::styled(fit(&rec.summary(), w.saturating_sub(2)), fg(TEXT)))).collect();
    menu(f, body, rows, app.history_selected);
}

fn draw_history_detail(f: &mut Frame, app: &mut App) {
    let hints = theme::keys(&[("↑↓", "scroll"), ("esc", "back")]);
    let Some(rec) = app.history_cache.get(app.history_selected) else { return };
    let right = Line::from(Span::styled(format!("{} · {}s", rec.started_at.format("%Y-%m-%d %H:%M"), rec.duration_secs()), fg(MUTE)));
    let body = theme::chrome(f, "call history  /  transcript", right, None, hints);
    let [meta, _, text] = Layout::vertical([Constraint::Length(3), Constraint::Length(1), Constraint::Min(0)]).areas(body);
    f.render_widget(
        Paragraph::new(vec![kv("stt", 8, rec.stt_backend.clone()), kv("llm", 8, rec.llm_backend.clone()), kv("tts", 8, rec.tts_backend.clone())]),
        meta,
    );
    let lines = call_view::transcript_lines(&rec.transcript, None, text.width as usize);
    let max_scroll = lines.len().saturating_sub(text.height as usize);
    app.detail_scroll = app.detail_scroll.min(max_scroll);
    f.render_widget(Paragraph::new(lines.into_iter().skip(app.detail_scroll).collect::<Vec<_>>()), text);
}

// ── Loading ─────────────────────────────────────────────────────────────────

fn draw_loading(f: &mut Frame, app: &mut App) {
    let body = theme::chrome(f, "call", Line::default(), None, theme::keys(&[("esc", "cancel")]));
    const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let spin = SPINNER[app.loading_tick % SPINNER.len()];
    let secs = app.loading_tick as f32 * 0.033;
    let lines = vec![
        Line::from(vec![Span::styled(format!("{spin} "), fg(ACCENT)), Span::styled(app.loading_label.clone(), bold(TEXT)), Span::styled(format!("   {secs:.0}s"), fg(MUTE))]),
        Line::from(""),
        Line::from(Span::styled("loading the VAD, opening the audio devices, connecting providers", fg(MUTE))),
        Line::from(Span::styled(fit(&app.loading_stack, body.width as usize), fg(MUTE))),
    ];
    let y = body.y + body.height.saturating_sub(lines.len() as u16) / 3;
    f.render_widget(Paragraph::new(lines), Rect { y, height: 4.min(body.height), ..body });
}

// ── Edit overlay ────────────────────────────────────────────────────────────

fn draw_edit_overlay(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let Some(buf) = app.edit_buffer.as_mut() else { return };
    let w = (area.width * 8 / 10).clamp(40, 110).min(area.width);
    let h = 6u16.min(area.height);
    let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h };
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(fg(HAIRLINE))
        .style(ratatui::style::Style::default().bg(ELEVATED))
        .title(Span::styled(format!(" {} ", buf.label), bold(TEXT)));
    let inner = block.inner(rect).inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
    f.render_widget(block, rect);
    let [value, _, hint, keys] = Layout::vertical([Constraint::Length(1); 4]).areas(inner);

    let prompt = "› ";
    let content_w = (value.width as usize).saturating_sub(prompt.len() + 1).max(1);
    buf.adjust_scroll(content_w);
    let (visible, vcur) = buf.visible(content_w);
    let chars: Vec<char> = visible.chars().collect();
    let before: String = chars.iter().take(vcur).collect();
    let cursor: String = chars.get(vcur).map_or(" ".into(), |c| c.to_string());
    let after: String = chars.iter().skip(vcur + 1).collect();
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(prompt, fg(ACCENT)),
            Span::styled(before, fg(TEXT)),
            Span::styled(cursor, ratatui::style::Style::default().fg(ELEVATED).bg(TEXT)),
            Span::styled(after, fg(TEXT)),
        ])),
        value,
    );
    let hint_line = match &buf.error {
        Some(err) => Line::from(Span::styled(err.clone(), fg(DANGER))),
        None => Line::from(Span::styled(format!("{}   {}/{} chars", buf.kind.hint(), buf.cursor_chars(), buf.char_count()), fg(MUTE))),
    };
    f.render_widget(Paragraph::new(hint_line), hint);
    f.render_widget(Paragraph::new(theme::keys(&[("enter", "save"), ("esc", "cancel"), ("⌥←→", "word"), ("⌃U", "clear")])), keys);
}
