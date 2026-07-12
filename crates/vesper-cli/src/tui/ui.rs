//! Drawing functions. Each screen renders into a single `Frame`.

use ratatui::layout::{Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Gauge, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

use crate::session_runtime::Phase;
use crate::history::Speaker;
use crate::tui::app::{App, ConfigSection, Screen};
use crate::tui::screens;

const ACCENT: Color = Color::Rgb(255, 73, 109); // VESPER's iconic glow
const DIM: Color = Color::Rgb(120, 120, 130);

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    match app.screen {
        Screen::Home => draw_home(f, app, area),
        Screen::Configure => draw_configure(f, app, area),
        Screen::ConfigureBackend => draw_configure_backend(f, app, area),
        Screen::ConfigureFields => draw_configure_fields(f, app, area),
        Screen::Blueprint => draw_blueprint(f, app, area),
        Screen::History => draw_history(f, app, area),
        Screen::HistoryDetail => draw_history_detail(f, app, area),
        Screen::VoicePicker => draw_voice_picker(f, app, area),
        Screen::Loading => draw_loading(f, app, area),
        Screen::Call => draw_call(f, app, area),
    }

    if app.edit_buffer.is_some() {
        draw_edit_overlay(f, area, app);
    }
}

fn frame(title: &str) -> Block {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .title(Span::styled(format!(" {title} "), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)))
}

fn draw_home(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(8),
            Constraint::Min(8),
            Constraint::Length(3),
        ])
        .split(area);

    // Banner
    let banner = Paragraph::new(vec![
        Line::from(Span::styled("  V E S P E R", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))),
        Line::from(Span::styled("  Voice Exchange & Synchronous Perception-Expression Runtime", Style::default().fg(DIM))),
        Line::from(""),
        Line::from(Span::styled(
            format!("  {}  ·  {}  ·  {}  ·  {}",
                tag("STT", &app.config.stt.backend),
                tag("TTS", &app.config.tts.backend),
                tag("LLM", &app.config.llm.backend),
                tag("VAD", &app.config.vad.backend),
            ),
            Style::default().fg(Color::White),
        )),
    ])
    .block(frame("VESPER"));
    f.render_widget(banner, chunks[0]);

    // Menu
    let items = [
        "▶  Start call",
        "⚙  Configure backends",
        "📐 Pipeline blueprint",
        "📜 History",
        "🚪 Quit",
    ];
    let list_items: Vec<ListItem> = items
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let style = if i == app.home_selected {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(format!("  {label}  "), style)))
        })
        .collect();
    let menu = List::new(list_items).block(frame("Menu"));
    f.render_widget(menu, chunks[1]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("navigate   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("select   "),
        Span::styled("q ", Style::default().fg(ACCENT)),
        Span::raw("quit"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[2]);

    if !app.call_status_msg.is_empty() {
        let msg_area = chunks[1].inner(Margin { horizontal: 2, vertical: 1 });
        let msg = Paragraph::new(app.call_status_msg.clone())
            .style(Style::default().fg(Color::Red))
            .wrap(Wrap { trim: true });
        f.render_widget(msg, Rect {
            x: msg_area.x,
            y: msg_area.y + msg_area.height.saturating_sub(2),
            width: msg_area.width,
            height: 2,
        });
    }
}

fn tag(label: &str, value: &str) -> String {
    format!("{label}={value}")
}

fn draw_configure(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let items: Vec<ListItem> = ConfigSection::ALL
        .iter()
        .enumerate()
        .map(|(i, sec)| {
            // active_backend() maps internal "stub" → "off" for turn detectors.
            let active = app.active_backend(*sec).to_string();
            let text = format!("  {:<24}  active: {}", sec.title(), active);
            let style = if i == app.config_section_selected {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();

    let list = List::new(items).block(frame("Configure backends"));
    f.render_widget(list, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("section   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("open   "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("back"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_configure_backend(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let section = app.current_section();
    let backends = section.backends();
    let active = app.active_backend(section).to_string();

    let items: Vec<ListItem> = backends
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let marker = if **name == active { "●" } else { "○" };
            let text = format!("  {marker}  {name}");
            let style = if i == app.config_backend_selected {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else if **name == active {
                Style::default().fg(ACCENT)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();

    let title = format!("{} — choose backend", section.title());
    let list = List::new(items).block(frame(&title));
    f.render_widget(list, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("select   "),
        Span::styled("Space ", Style::default().fg(ACCENT)),
        Span::raw("activate   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("activate + edit fields   "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("back"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_configure_fields(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let section = app.current_section();
    let backend = app.current_backend_name();
    let fields = screens::fields_for(section, &backend, &app.config);

    let items: Vec<ListItem> = if fields.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "  (no editable fields for this backend)",
            Style::default().fg(DIM),
        )))]
    } else {
        fields
            .iter()
            .enumerate()
            .map(|(i, (name, value))| {
                let text = format!("  {name:<20}  {value}");
                let style = if i == app.config_field_selected {
                    Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                };
                ListItem::new(Line::from(Span::styled(text, style)))
            })
            .collect()
    };

    let title = format!("{} — {} fields", section.title(), backend);
    let list = List::new(items).block(frame(&title));
    f.render_widget(list, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("field   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("edit   "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("back"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_blueprint(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let fields = screens::blueprint_fields(&app.config);
    let items: Vec<ListItem> = fields
        .iter()
        .enumerate()
        .map(|(i, (name, value))| {
            let text = format!("  {name:<26}  {value}");
            let style = if i == app.config_field_selected {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();

    let list = List::new(items).block(frame("Pipeline blueprint (timing + sample rates)"));
    f.render_widget(list, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("field   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("edit   "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("back"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_history(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let items: Vec<ListItem> = if app.history_cache.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "  (no past calls — start one from the main menu)",
            Style::default().fg(DIM),
        )))]
    } else {
        app.history_cache
            .iter()
            .enumerate()
            .map(|(i, rec)| {
                let style = if i == app.history_selected {
                    Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                };
                ListItem::new(Line::from(Span::styled(format!("  {}", rec.summary()), style)))
            })
            .collect()
    };

    let title = format!("History  ({} calls)", app.history_cache.len());
    let list = List::new(items).block(frame(&title));
    f.render_widget(list, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("scroll   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("view transcript   "),
        Span::styled("d ", Style::default().fg(ACCENT)),
        Span::raw("delete   "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("back"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_history_detail(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let Some(rec) = app.history_cache.get(app.history_selected) else {
        return;
    };

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("  Started: ", Style::default().fg(DIM)),
        Span::raw(rec.started_at.format("%Y-%m-%d %H:%M:%S UTC").to_string()),
        Span::styled("    Duration: ", Style::default().fg(DIM)),
        Span::raw(format!("{}s", rec.duration_secs())),
    ]));
    lines.push(Line::from(vec![
        Span::styled("  Stack:   ", Style::default().fg(DIM)),
        Span::raw(format!(
            "stt={}  tts={}  llm={}  vad={}",
            rec.stt_backend, rec.tts_backend, rec.llm_backend, rec.vad_backend
        )),
    ]));
    lines.push(Line::from(""));

    for entry in &rec.transcript {
        let (who, who_style) = match entry.speaker {
            Speaker::User => ("you ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            Speaker::Assistant => ("vesper", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  {who}: "), who_style),
            Span::raw(entry.text.clone()),
        ]));
    }

    let title = format!("Call · {}", rec.id);
    let para = Paragraph::new(lines)
        .block(frame(&title))
        .wrap(Wrap { trim: false });
    f.render_widget(para, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  Esc ", Style::default().fg(ACCENT)),
        Span::raw("back to list"),
    ])).style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_voice_picker(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(3)])
        .split(area);

    let section = app.current_section();
    let backend = app.current_backend_name();
    let presets = crate::tui::voice_catalog::presets(section, &backend);
    let has_custom = crate::tui::voice_catalog::supports_custom(section, &backend);
    let default_id = crate::tui::voice_catalog::default_preset(section, &backend);

    let mut items: Vec<ListItem> = presets
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let is_focus = i == app.voice_picker_selected;
            let is_default = p.id == default_id;
            let bullet = if is_focus { "●" } else { "○" };
            let suffix = if is_default { "  (default)" } else { "" };
            let text = format!("  {bullet}  {}{}", p.display, suffix);
            let style = if is_focus {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();

    if has_custom {
        let i = presets.len();
        let is_focus = i == app.voice_picker_selected;
        let bullet = if is_focus { "●" } else { "○" };
        let style = if is_focus {
            Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Yellow)
        };
        items.push(ListItem::new(Line::from(Span::styled(
            format!("  {bullet}  custom… (supply your own voice example)"),
            style,
        ))));
    }

    let title = format!("{} — pick voice", backend);
    let list = List::new(items).block(frame(&title));
    f.render_widget(list, chunks[0]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  ↑↓ ", Style::default().fg(ACCENT)),
        Span::raw("select   "),
        Span::styled("Enter ", Style::default().fg(ACCENT)),
        Span::raw("commit   "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("cancel"),
    ]))
    .style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[1]);
}

fn draw_loading(f: &mut Frame, app: &mut App, area: Rect) {
    // Centered card with a moving gauge.
    let card_w = (area.width * 7 / 10).max(50).min(area.width);
    let card_h = 9u16.min(area.height);
    let x = area.x + (area.width.saturating_sub(card_w)) / 2;
    let y = area.y + (area.height.saturating_sub(card_h)) / 2;
    let card = Rect { x, y, width: card_w, height: card_h };

    f.render_widget(ratatui::widgets::Clear, card);

    // Outer block
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(ACCENT))
        .title(Span::styled(
            " Loading ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(card);
    f.render_widget(block, card);

    // Lay out inside: label / gauge / stack
    let inner_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let label = if app.loading_label.is_empty() {
        "Preparing models…".to_string()
    } else {
        app.loading_label.clone()
    };
    let spinner_frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let frame_char = spinner_frames[app.loading_tick % spinner_frames.len()];
    let row1 = Paragraph::new(Line::from(vec![
        Span::styled(format!(" {frame_char} "), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(label, Style::default().fg(Color::White)),
    ]));
    f.render_widget(row1, inner_chunks[0]);

    // Indeterminate-style gauge: bounces along.
    let pct = ((app.loading_tick * 7) % 100) as u16;
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(ACCENT))
        .ratio((pct as f64) / 100.0)
        .label(Span::styled(
            "extracting embedded model weights",
            Style::default().fg(Color::White),
        ));
    f.render_widget(gauge, inner_chunks[2]);

    let stack_line = Paragraph::new(Line::from(Span::styled(
        format!(" {}", app.loading_stack),
        Style::default().fg(DIM),
    )));
    f.render_widget(stack_line, inner_chunks[3]);

    let hint = Paragraph::new(Line::from(Span::styled(
        "  Esc to cancel",
        Style::default().fg(DIM),
    )));
    f.render_widget(hint, inner_chunks[4]);
}

fn draw_call(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(14), // pipeline lanes panel (10 rows + borders)
            Constraint::Min(8),     // transcript
            Constraint::Length(3),  // hints
        ])
        .split(area);

    draw_pipeline_lanes(f, app, chunks[0]);

    // ── Transcript ──────────────────────────────────────────────────────────
    let mut lines: Vec<Line> = Vec::new();
    if let Some(rec) = &app.call_record {
        for entry in &rec.transcript {
            let (who, style) = match entry.speaker {
                Speaker::User      => ("you  ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Speaker::Assistant => ("vesper", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            };
            lines.push(Line::from(vec![
                Span::styled(format!("  {who}: "), style),
                Span::raw(entry.text.clone()),
            ]));
        }
    }
    if !app.call_assistant_buf.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("  vesper: ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(format!("{}▌", app.call_assistant_buf), Style::default().fg(Color::White)),
        ]));
    }
    if !app.call_status_msg.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  ⚠ {}", app.call_status_msg),
            Style::default().fg(Color::Red),
        )));
    }

    let height = chunks[1].height.saturating_sub(2) as usize;
    if lines.len() > height {
        let skip = lines.len() - height;
        lines = lines.into_iter().skip(skip).collect();
    }

    let para = Paragraph::new(lines)
        .block(frame("Transcript"))
        .wrap(Wrap { trim: false });
    f.render_widget(para, chunks[1]);

    let hints = Paragraph::new(Line::from(vec![
        Span::styled("  Esc / Ctrl-C ", Style::default().fg(ACCENT)),
        Span::raw("end call & save transcript"),
    ])).style(Style::default().fg(DIM));
    f.render_widget(hints, chunks[2]);
}

/// Render the 10-row Pipeline panel. One row per stage; each row shows
/// an emoji, the stage name, a bar (when applicable), and a status
/// string with color reflecting active/idle/warn.
fn draw_pipeline_lanes(f: &mut Frame, app: &mut App, area: Rect) {
    let lanes = &app.lane_state;

    // Mic / speaker amplitudes come from the runtime's level meter,
    // not from the event stream — that's a per-byte signal too noisy
    // for SessionEvent.
    let mic_rms_bin: u64 = if lanes.vad_fresh.within(500) {
        ((lanes.vad_rms.min(0.3) / 0.3) * 100.0).clamp(0.0, 100.0) as u64
    } else { 0 };
    let spk_recent = lanes.playback_fresh.within(1000);
    let spk_meter: Vec<u64> = match app.session_handle.as_ref() {
        Some(h) => h.level_meter.lock().map(|g| g.iter().copied().collect()).unwrap_or_default(),
        None => Vec::new(),
    };

    // Build the 10 lane lines as styled spans.
    let mut lines: Vec<Line> = Vec::with_capacity(11);

    // Helper: 10-wide block bar.
    fn bar(v: f32, width: usize) -> String {
        let filled = ((v.clamp(0.0, 1.0)) * width as f32).round() as usize;
        let mut s = String::with_capacity(width);
        for i in 0..width { s.push(if i < filled { '▓' } else { '░' }); }
        s
    }
    // Helper: pick color for a lane.
    let active = Style::default().fg(Color::Green).add_modifier(Modifier::BOLD);
    let armed  = Style::default().fg(Color::Yellow);
    let idle   = Style::default().fg(DIM);
    let warn   = Style::default().fg(Color::Red);
    let accent = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);

    // 🎤 Mic
    {
        let style = if mic_rms_bin > 5 { active } else { idle };
        lines.push(Line::from(vec![
            Span::raw(" 🎤  Mic       "),
            Span::styled(bar(mic_rms_bin as f32 / 100.0, 12), style),
            Span::raw(format!(" rms {:.3}", lanes.vad_rms)),
        ]));
    }

    // 🗣️ VAD
    {
        let (emoji, style) = if lanes.vad_fresh.within(500) && lanes.vad_is_speech {
            ("🗣️ voice", active)
        } else if lanes.vad_fresh.within(500) {
            ("🚫 silence", idle)
        } else {
            ("💤 idle", idle)
        };
        lines.push(Line::from(vec![
            Span::raw(" 👂  VAD       "),
            Span::styled(emoji.to_string(), style),
        ]));
    }

    // ⏱️ Silence
    {
        let timeout = app.config.blueprint.silence_timeout_ms.max(1);
        let line = match lanes.silence_remaining_ms {
            Some(r) if lanes.silence_fresh.within(1500) => {
                let frac = (r as f32 / timeout as f32).clamp(0.0, 1.0);
                let style = if frac < 0.15 { armed } else { active };
                Line::from(vec![
                    Span::raw(" ⏱️   Silence   "),
                    Span::styled(bar(frac, 12), style),
                    Span::raw(format!(" {r} / {timeout} ms")),
                ])
            }
            _ => Line::from(vec![
                Span::raw(" ⏱️   Silence   "),
                Span::styled("💤 idle".to_string(), idle),
            ]),
        };
        lines.push(line);
    }

    // 🎧 Audio EOU — tri-state: off (stub) / listening (armed, stale) /
    //                          🎤 talking (fresh, prob<threshold) /
    //                          🛑 done talking (fresh, prob≥threshold)
    {
        let line = if !lanes.audio_eou_armed {
            // No real detector configured (or session just spawned).
            Line::from(vec![
                Span::raw(" 🎧  Audio EOU "),
                Span::styled("💤 off".to_string(), idle),
            ])
        } else if lanes.audio_eou_fresh.within(2000)
            && lanes.audio_eou_threshold > 0.0
            && lanes.audio_eou_threshold.is_finite()
        {
            let ended = lanes.audio_eou_prob >= lanes.audio_eou_threshold;
            let style = if ended { active } else { armed };
            Line::from(vec![
                Span::raw(" 🎧  Audio EOU "),
                Span::styled(bar(lanes.audio_eou_prob, 12), style),
                Span::raw(format!(
                    " {:.2} / {:.2}  {}",
                    lanes.audio_eou_prob,
                    lanes.audio_eou_threshold,
                    if ended { "🛑 done talking" } else { "🎤 talking…" },
                )),
            ])
        } else {
            // Armed but no fresh prediction — between turns.
            let threshold_str = if lanes.audio_eou_threshold > 0.0 {
                format!(" (≥ {:.2})", lanes.audio_eou_threshold)
            } else {
                String::new()
            };
            Line::from(vec![
                Span::raw(" 🎧  Audio EOU "),
                Span::styled(format!("🎧 listening{threshold_str}"), armed),
            ])
        };
        lines.push(line);
    }

    // 🔤 Text EOU — same tri-state, longer freshness window since text EOU
    // only re-runs when ASR returns a transcript.
    {
        let line = if !lanes.text_eou_armed {
            Line::from(vec![
                Span::raw(" 🔤  Text EOU  "),
                Span::styled("💤 off".to_string(), idle),
            ])
        } else if lanes.text_eou_fresh.within(5000)
            && lanes.text_eou_threshold > 0.0
            && lanes.text_eou_threshold.is_finite()
        {
            let ended = lanes.text_eou_prob >= lanes.text_eou_threshold;
            let style = if ended { active } else { armed };
            Line::from(vec![
                Span::raw(" 🔤  Text EOU  "),
                Span::styled(bar(lanes.text_eou_prob, 12), style),
                Span::raw(format!(
                    " {:.2} / {:.2}  {}",
                    lanes.text_eou_prob,
                    lanes.text_eou_threshold,
                    if ended { "🛑 done talking" } else { "🎤 talking…" },
                )),
            ])
        } else {
            let threshold_str = if lanes.text_eou_threshold > 0.0 {
                format!(" (≥ {:.2})", lanes.text_eou_threshold)
            } else {
                String::new()
            };
            Line::from(vec![
                Span::raw(" 🔤  Text EOU  "),
                Span::styled(format!("🔤 listening{threshold_str}"), armed),
            ])
        };
        lines.push(line);
    }

    // 🎙️ ASR
    {
        let (status, style) = if lanes.asr_busy {
            ("🎙️ transcribing…".to_string(), accent)
        } else if !lanes.asr_last_transcript.is_empty() {
            let preview: String = if lanes.asr_last_transcript.chars().count() > 40 {
                format!("{}…", lanes.asr_last_transcript.chars().take(40).collect::<String>())
            } else {
                lanes.asr_last_transcript.clone()
            };
            (format!("✓ idle (last: \"{preview}\")"), idle)
        } else {
            ("💤 idle".to_string(), idle)
        };
        lines.push(Line::from(vec![
            Span::raw(" 🎙️   ASR       "),
            Span::styled(status, style),
        ]));
    }

    // 🚪 Gate
    {
        let (status, style) = match lanes.gate_last_path {
            Some(p) if lanes.gate_fresh.within(3000) => (
                format!("🟢 fired ({})", p.label()),
                active,
            ),
            Some(p) => (
                format!("◯ last: {} ({}s ago)", p.label(), lanes.gate_fresh.0.elapsed().as_secs()),
                idle,
            ),
            None => ("💤 idle".to_string(), idle),
        };
        lines.push(Line::from(vec![
            Span::raw(" 🚪  Gate      "),
            Span::styled(status, style),
        ]));
    }

    // 💭 LLM
    {
        let (status, style) = if lanes.llm_streaming {
            (format!("💭 streaming ({} tokens)", lanes.llm_token_count), active)
        } else if lanes.llm_token_count > 0 {
            (format!("✓ idle (last: {} tokens)", lanes.llm_token_count), idle)
        } else {
            ("💤 idle".to_string(), idle)
        };
        lines.push(Line::from(vec![
            Span::raw(" 💭  LLM       "),
            Span::styled(status, style),
        ]));
    }

    // 🔉 TTS
    {
        let (status, style) = if lanes.tts_active {
            (
                format!("🗣️ synthesising sentence {} ({} chars)", lanes.tts_sentence_idx, lanes.tts_chars),
                accent,
            )
        } else if lanes.tts_sentence_idx > 0 {
            (
                format!("✓ idle (last: {} samples)", lanes.tts_last_samples),
                if lanes.tts_last_samples == 0 { warn } else { idle },
            )
        } else {
            ("💤 idle".to_string(), idle)
        };
        lines.push(Line::from(vec![
            Span::raw(" 🔉  TTS       "),
            Span::styled(status, style),
        ]));
    }

    // 🔊 Speaker
    {
        // Use the recent samples from the level meter (post-resample,
        // pre-cpal) for an amplitude indicator, plus the byte counter
        // for "has anything ever reached the sink?"
        let max_recent = spk_meter.iter().rev().take(16).copied().max().unwrap_or(0);
        let amp = (max_recent as f32 / 100.0).clamp(0.0, 1.0);
        let style = if spk_recent && lanes.playback_total_bytes > 0 {
            active
        } else if lanes.playback_total_bytes == 0 {
            idle
        } else {
            armed
        };
        lines.push(Line::from(vec![
            Span::raw(" 🔊  Speaker   "),
            Span::styled(bar(amp, 12), style),
            Span::raw(format!(" {} bytes total", lanes.playback_total_bytes)),
        ]));
    }

    // ⚠️ Last warn / 🛑 Last error
    if let Some(w) = &lanes.last_warn {
        if lanes.last_warn_fresh.within(10_000) {
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled(format!("⚠️  {w}"), warn),
            ]));
        }
    }

    let stack_line = Line::from(vec![
        Span::styled(
            format!(
                "  stt={} · tts={} · llm={} · vad={}",
                app.config.stt.backend,
                app.config.tts.backend,
                app.config.llm.backend,
                app.config.vad.backend,
            ),
            Style::default().fg(DIM),
        ),
    ]);

    let title = match app.session_state {
        Phase::Listening   => " Pipeline · 💤 listening ",
        Phase::HearingUser => " Pipeline · 🗣️ hearing user ",
        Phase::Thinking    => " Pipeline · 💭 thinking ",
        Phase::Speaking    => " Pipeline · 🔊 vesper speaking ",
    };
    let title_color = match app.session_state {
        Phase::Listening => Color::Green,
        Phase::HearingUser => Color::Cyan,
        Phase::Thinking => Color::Yellow,
        Phase::Speaking => ACCENT,
    };

    let para = Paragraph::new({
        let mut all = lines;
        all.push(stack_line);
        all
    })
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(title_color))
            .title(Span::styled(title, Style::default().fg(title_color).add_modifier(Modifier::BOLD))),
    );
    f.render_widget(para, area);
}

fn draw_edit_overlay(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(buf) = app.edit_buffer.as_mut() else { return; };

    // Card spans 80% of the screen width (min 50, max 110) so long paths /
    // prompts have room. Height is 7 lines: input + hint + (optional) error.
    let w = (area.width * 8 / 10).clamp(50, 110).min(area.width);
    let h = 7u16.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect { x, y, width: w, height: h };

    // Clear underlying frame so the modal stands out.
    f.render_widget(ratatui::widgets::Clear, rect);

    // Outer block.
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(ACCENT))
        .title(Span::styled(
            format!(" Edit · {} ", buf.label),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let inner_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // value row
            Constraint::Length(1), // hint / error row
            Constraint::Length(1), // shortcut row
        ])
        .split(inner);

    // ── Value row ──────────────────────────────────────────────────────────
    let prompt = " › ";
    let prompt_w = prompt.chars().count();
    // 1 char for the cursor (always rendered as a block so it shows even when
    // sitting at the very end of the value).
    let content_width = (inner_chunks[0].width as usize).saturating_sub(prompt_w + 1).max(1);
    buf.adjust_scroll(content_width);
    let (visible, vcur) = buf.visible(content_width);

    // Split visible into "before cursor", "cursor char", "after cursor".
    let chars: Vec<char> = visible.chars().collect();
    let before: String = chars.iter().take(vcur).collect();
    let cur_char: String = chars.get(vcur).copied().map(|c| c.to_string()).unwrap_or(" ".to_string());
    let after: String = if vcur < chars.len() {
        chars.iter().skip(vcur + 1).collect()
    } else {
        String::new()
    };

    let value_line = Line::from(vec![
        Span::styled(prompt, Style::default().fg(ACCENT)),
        Span::styled(before, Style::default().fg(Color::White)),
        Span::styled(
            cur_char,
            Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(after, Style::default().fg(Color::White)),
    ]);
    f.render_widget(Paragraph::new(value_line), inner_chunks[0]);

    // ── Hint or validation error ───────────────────────────────────────────
    let hint_line = match &buf.error {
        Some(err) => Line::from(Span::styled(
            format!("  ⚠ {err}"),
            Style::default().fg(Color::Red),
        )),
        None => Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(buf.kind.hint(), Style::default().fg(DIM)),
            Span::styled(
                format!("   ·   {}/{} chars", buf.cursor_chars(), buf.char_count()),
                Style::default().fg(DIM),
            ),
        ]),
    };
    f.render_widget(Paragraph::new(hint_line), inner_chunks[1]);

    // ── Shortcut row ───────────────────────────────────────────────────────
    let shortcuts = Line::from(vec![
        Span::styled("  Enter ", Style::default().fg(ACCENT)),
        Span::raw("commit  "),
        Span::styled("Esc ", Style::default().fg(ACCENT)),
        Span::raw("cancel  "),
        Span::styled("←/→ ", Style::default().fg(ACCENT)),
        Span::raw("move  "),
        Span::styled("⌥←/→ ", Style::default().fg(ACCENT)),
        Span::raw("word  "),
        Span::styled("Home/End ", Style::default().fg(ACCENT)),
        Span::raw("ends  "),
        Span::styled("⌃W ", Style::default().fg(ACCENT)),
        Span::raw("del word  "),
        Span::styled("⌃U/⌃K ", Style::default().fg(ACCENT)),
        Span::raw("clear"),
    ]);
    f.render_widget(
        Paragraph::new(shortcuts).style(Style::default().fg(DIM)),
        inner_chunks[2],
    );
}
