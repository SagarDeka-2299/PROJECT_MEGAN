//! The TUI's look, after opencode: one dark surface, one monospace voice,
//! hairline rules instead of boxes, a single blue accent, and the Apple
//! semantic colours only where they carry meaning. No emoji.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

pub const SURFACE: Color = Color::Rgb(0x20, 0x1d, 0x1d);
pub const ELEVATED: Color = Color::Rgb(0x30, 0x2c, 0x2c);
pub const TEXT: Color = Color::Rgb(0xfd, 0xfc, 0xfc);
pub const MUTE: Color = Color::Rgb(0x9a, 0x98, 0x98);
pub const HAIRLINE: Color = Color::Rgb(0x64, 0x62, 0x62);
pub const ACCENT: Color = Color::Rgb(0x00, 0x7a, 0xff);
pub const SUCCESS: Color = Color::Rgb(0x30, 0xd1, 0x58);
pub const WARNING: Color = Color::Rgb(0xff, 0x9f, 0x0a);
pub const DANGER: Color = Color::Rgb(0xff, 0x3b, 0x30);

/// Left/right padding inside every screen.
pub const PAD: u16 = 2;

pub fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

pub fn bold(c: Color) -> Style {
    fg(c).add_modifier(Modifier::BOLD)
}

/// A selected list row.
pub fn selected() -> Style {
    Style::default().fg(TEXT).bg(ELEVATED).add_modifier(Modifier::BOLD)
}

/// `s` cut to `width` columns, with an ellipsis when cut.
pub fn fit(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// `key label   key label …` in the footer.
pub fn keys(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, (k, label)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(k.to_string(), fg(TEXT)));
        spans.push(Span::styled(format!(" {label}"), fg(MUTE)));
    }
    Line::from(spans)
}

/// A hairline rule across `area`, optionally carrying a label on the left.
pub fn rule(f: &mut Frame, area: Rect, label: &str) {
    let w = area.width as usize;
    let line = if label.is_empty() {
        Line::from(Span::styled("─".repeat(w), fg(HAIRLINE)))
    } else {
        let head = format!("── {label} ");
        let rest = w.saturating_sub(head.chars().count());
        Line::from(vec![Span::styled(head, fg(MUTE)), Span::styled("─".repeat(rest), fg(HAIRLINE))])
    };
    f.render_widget(Paragraph::new(line), area);
}

/// The frame shared by every screen: header (`VESPER / title` + a right-hand
/// line), a rule, the body, an optional status line and the key hints.
/// Returns the padded body area.
pub fn chrome(f: &mut Frame, title: &str, right: Line<'_>, status: Option<(&str, Color)>, hints: Line<'_>) -> Rect {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(SURFACE).fg(TEXT)), area);
    let status_h = u16::from(status.is_some());
    let [head, top_rule, body, bottom_rule, status_row, hint_row] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(status_h),
        Constraint::Length(1),
    ])
    .areas(area);
    let pad = |r: Rect| Rect { x: r.x + PAD, width: r.width.saturating_sub(PAD * 2), ..r };

    let right_w = (right.width() as u16).min(pad(head).width / 2);
    let [left, right_area] = Layout::horizontal([Constraint::Min(0), Constraint::Length(right_w)]).areas(pad(head));
    let mut title_spans = vec![Span::styled("VESPER", bold(TEXT))];
    if !title.is_empty() {
        title_spans.push(Span::styled(format!("  /  {title}"), fg(MUTE)));
    }
    f.render_widget(Paragraph::new(Line::from(title_spans)), left);
    f.render_widget(Paragraph::new(right).alignment(ratatui::layout::Alignment::Right), right_area);
    rule(f, top_rule, "");
    rule(f, bottom_rule, "");
    if let Some((msg, color)) = status {
        f.render_widget(Paragraph::new(Span::styled(fit(msg, pad(status_row).width as usize), fg(color))), pad(status_row));
    }
    f.render_widget(Paragraph::new(hints), pad(hint_row));
    Rect { y: body.y + 1, height: body.height.saturating_sub(1), ..pad(body) }
}
