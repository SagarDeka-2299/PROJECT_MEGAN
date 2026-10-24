//! The live call screen: who is talking (waveforms), what every stage is
//! doing (from the observer's [`Snapshot`]), the conversation, and how long
//! the user waited.
//!
//! ```text
//!  VESPER  /  call                                   ● speaking   turn 3   01:42
//!  ──────────────────────────────────────────────────────────────────────────────
//!  you             ▂▅▇▅▂
//!  quiet     ▁▁▁▃▇█████▇▃▁▁▁
//!  vesper    …
//!  ── pipeline ──────────────────────────────────────────────────────────────────
//!  vad      silence                   turn     ended · judge
//!  silence  —                         llm      streaming · 42 tok
//!  asr      idle · 310 ms             tts      sentence 3
//!  judge    complete → reply          audio    playing
//!  agent    speech in progress        barge-in 1 by you · 1 by agent
//!  ── conversation ──────────────────────────────────────────────────────────────
//!  you     what's the weather like in paris
//!  vesper  It's sunny and 24 degrees right now.▍
//!  ── latency ───────────────────────────────────────────────────────────────────
//!  response 1.65 s   turn detect 900 ms   asr 310 ms   llm 400 ms   audio 750 ms
//! ```

use std::collections::VecDeque;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use vesper::observe::Judgement;
use vesper::{CacheRoute, GatePath, InsertKind, Phase, Snapshot};

use vesper_link::history::{Speaker, TranscriptEntry};
use vesper_link::local::Origin;
use crate::tui::app::App;
use crate::tui::theme::{self, bold, fg, fit, ACCENT, DANGER, HAIRLINE, MUTE, SUCCESS, TEXT, WARNING};

/// Width of the name column in the waveform and conversation sections.
const NAME_W: usize = 10;
/// A ruling / end of turn stays highlighted this long.
const FRESH_MS: u64 = 4_000;
/// Speaker RMS above this counts as audible.
const AUDIBLE: f32 = 0.004;

/// Audible within the last ~250 ms (bridges the gaps between sentences).
fn audible(levels: &VecDeque<f32>) -> bool {
    levels.iter().rev().take(8).any(|l| *l > AUDIBLE)
}

pub fn draw(f: &mut Frame, app: &App) {
    let Some(call) = &app.call else { return };
    let snap = call.snapshot.clone();
    let now = call.now_ms();
    let elapsed = app.call_record.as_ref().map_or(0, |r| r.duration_secs().max(0));

    let (label, phase_color) = phase_style(snap.phase);
    let right = Line::from(vec![
        Span::styled("● ", fg(phase_color)),
        Span::styled(label, bold(phase_color)),
        Span::styled(format!("   turn {}   {:02}:{:02}", snap.counters.turns, elapsed / 60, elapsed % 60), fg(MUTE)),
    ]);
    let notice = snap.notice.as_ref().filter(|n| now.saturating_sub(n.t_ms) < 8_000).map(|n| (n.text.as_str(), if n.error { DANGER } else { WARNING }));
    let mut hints = theme::keys(&[("esc", "end call")]);
    if call.origin == Origin::Remote {
        hints.spans.push(Span::styled("   on the web app's audio", fg(MUTE)));
    }
    if let Some(addr) = &app.remote {
        hints.spans.push(Span::styled(format!("   remote ws://{addr}"), fg(MUTE)));
    }
    let body = theme::chrome(f, "call", right, notice, hints);

    // Drop sections, least important first, on short terminals.
    let show_pipeline = body.height >= 17;
    let show_waves = body.height >= 10;
    let [waves, pipe_rule, pipeline, conv_rule, conversation, lat_rule, latency] = Layout::vertical([
        Constraint::Length(if show_waves { 5 } else { 0 }),
        Constraint::Length(u16::from(show_pipeline)),
        Constraint::Length(if show_pipeline { 5 } else { 0 }),
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(body);

    if show_waves {
        draw_waves(f, waves, app, &snap);
    }
    if show_pipeline {
        theme::rule(f, pipe_rule, "pipeline");
        draw_pipeline(f, pipeline, app, &snap, now);
    }
    theme::rule(f, conv_rule, "conversation");
    draw_conversation(f, conversation, app);
    theme::rule(f, lat_rule, "latency");
    f.render_widget(Paragraph::new(latency_line(&snap, latency.width as usize)), latency);
}

fn phase_style(p: Phase) -> (&'static str, Color) {
    match p {
        Phase::Listening => ("listening", MUTE),
        Phase::HearingUser => ("hearing you", ACCENT),
        Phase::Thinking => ("thinking", WARNING),
        Phase::Speaking => ("speaking", SUCCESS),
    }
}

// ── Waveforms ───────────────────────────────────────────────────────────────

fn draw_waves(f: &mut Frame, area: Rect, app: &App, snap: &Snapshot) {
    let [you, _, vesper] = Layout::vertical([Constraint::Length(2), Constraint::Length(1), Constraint::Length(2)]).areas(area);
    let playing = audible(&app.spk_wave);
    let rows = [
        (you, "you", &app.mic_wave, snap.user.speaking, ACCENT, if snap.user.speaking { "speaking" } else { "quiet" }),
        (vesper, "vesper", &app.spk_wave, playing, SUCCESS, if playing { "speaking" } else { "quiet" }),
    ];
    for (area, name, levels, live, color, state) in rows {
        let width = (area.width as usize).saturating_sub(NAME_W);
        let wave = bar_wave(levels, width, 2);
        let wave_color = if live { color } else { HAIRLINE };
        let lines: Vec<Line> = wave
            .into_iter()
            .enumerate()
            .map(|(i, w)| {
                let label = if i == 0 { Span::styled(format!("{name:<NAME_W$}"), bold(if live { color } else { TEXT })) } else { Span::styled(format!("{state:<NAME_W$}"), fg(MUTE)) };
                Line::from(vec![label, Span::styled(w, fg(wave_color))])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), area);
    }
}

/// A level history as bars `rows` cells high and `width` cells wide: one
/// sample per cell, newest on the right, eighth-block resolution. Block
/// elements render at full cell height in every monospace font.
fn bar_wave(levels: &VecDeque<f32>, width: usize, rows: usize) -> Vec<String> {
    const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let start = levels.len().saturating_sub(width);
    let mut samples: Vec<f32> = levels.iter().skip(start).copied().collect();
    // Right-align: pad the left with silence when the history is short.
    samples.splice(0..0, std::iter::repeat_n(0.0, width.saturating_sub(samples.len())));
    let full = rows * 8;
    // Loudness is perceptual: square-root scaling, full scale at RMS 0.2;
    // silence keeps a one-eighth baseline so the lane never looks dead.
    let units: Vec<usize> = samples.iter().map(|l| (((l / 0.2).max(0.0).sqrt().min(1.0) * full as f32).round() as usize).clamp(1, full)).collect();
    (0..rows)
        .map(|row| {
            let floor = (rows - 1 - row) * 8; // units below this row
            units.iter().map(|u| EIGHTHS[u.saturating_sub(floor).min(8)]).collect()
        })
        .collect()
}

// ── Pipeline ────────────────────────────────────────────────────────────────

fn draw_pipeline(f: &mut Frame, area: Rect, app: &App, snap: &Snapshot, now: u64) {
    let fresh = |t: u64| now.saturating_sub(t) < FRESH_MS;
    let (idle, busy) = (fg(MUTE), fg(ACCENT));
    let judge_armed = app.call.as_ref().is_some_and(|c| c.judge_armed);
    let timeout = app.config.blueprint.silence_timeout_ms.max(1);

    let vad = if snap.user.speaking { ("speech".to_string(), busy) } else { ("silence".to_string(), idle) };
    let silence = match snap.user.silence_left_ms {
        Some(left) if snap.phase == Phase::HearingUser && !snap.user.speaking => {
            let filled = ((left as f32 / timeout as f32) * 10.0).round().clamp(0.0, 10.0) as usize;
            (format!("{}{}  {left} ms", "━".repeat(filled), "─".repeat(10 - filled)), fg(if filled <= 2 { WARNING } else { TEXT }))
        }
        _ => ("—".to_string(), idle),
    };
    let asr = match (snap.asr.busy, snap.latency.asr) {
        (true, _) => ("transcribing".to_string(), busy),
        (false, Some(ms)) => (format!("idle · last {}", ms_label(ms)), idle),
        _ => ("idle".to_string(), idle),
    };
    let judge = match snap.judge.as_ref().filter(|r| fresh(r.t_ms)).map(|r| &r.outcome) {
        _ if !judge_armed => ("off".to_string(), idle),
        Some(Judgement::Complete) => ("complete → reply".to_string(), fg(SUCCESS)),
        Some(Judgement::NotDone { filler: Some(filler) }) => (format!("not done → \"{filler}\""), fg(WARNING)),
        Some(Judgement::NotDone { filler: None }) => ("not done".to_string(), fg(TEXT)),
        Some(Judgement::Garbled) => ("unclear → asked to repeat".to_string(), fg(WARNING)),
        Some(Judgement::Failed { reason }) => (format!("failed · {reason}"), fg(DANGER)),
        None => ("waiting for a pause".to_string(), idle),
    };
    let turn = match &snap.end_of_turn {
        _ if snap.phase == Phase::HearingUser => ("open".to_string(), busy),
        Some(e) if fresh(e.t_ms) => (format!("ended · {}", match e.path { GatePath::Fast => "judge", GatePath::Slow => "silence", GatePath::Unfinished => "unfinished" }), fg(SUCCESS)),
        _ => ("—".to_string(), idle),
    };
    let cached = snap.cache.last.as_ref().filter(|l| fresh(l.t_ms));
    let llm = if let Some(l) = cached.filter(|l| l.route == CacheRoute::AsIs) {
        (format!("cached answer as-is · {:.2} · no LLM call", l.score), fg(SUCCESS))
    } else if let Some(l) = cached.filter(|l| l.route == CacheRoute::AsContext && snap.llm.streaming) {
        (format!("streaming · {} tok · cached answer as context ({:.2})", snap.llm.tokens, l.score), busy)
    } else if snap.llm.streaming {
        (format!("streaming · {} tok", snap.llm.tokens), busy)
    } else if snap.llm.tokens > 0 {
        (format!("done · {} tok", snap.llm.tokens), idle)
    } else {
        ("idle".to_string(), idle)
    };
    let tts = if snap.tts.busy { (format!("sentence {}", snap.tts.sentence), busy) } else { ("idle".to_string(), idle) };
    let queued = |n: usize| if n > 0 { format!(" · {n} queued") } else { String::new() };
    let agent = match snap.agent.active {
        Some(kind) => (format!("{} in progress{}", insert_label(kind), queued(snap.agent.queued)), fg(WARNING)),
        None if snap.agent.queued > 0 => (format!("waiting{}", queued(snap.agent.queued)), fg(TEXT)),
        None if snap.cache.entries > 0 => (format!("idle · {} cached answer{}", snap.cache.entries, if snap.cache.entries == 1 { "" } else { "s" }), idle),
        None => (format!("idle · {} delivered", snap.agent.delivered), idle),
    };
    let barge = match (snap.counters.barge_ins, snap.agent.interrupts) {
        (0, _) => ("none".to_string(), idle),
        (n, 0) => (format!("{n} by you"), fg(TEXT)),
        (n, a) => (format!("{} by you · {a} by agent", n - a), fg(TEXT)),
    };
    let audio = if audible(&app.spk_wave) { ("playing".to_string(), fg(SUCCESS)) } else { ("idle".to_string(), idle) };

    let [left, right] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(area);
    let rows = |cells: [(&str, (String, ratatui::style::Style)); 5], width: u16| -> Vec<Line<'static>> {
        let value_w = (width as usize).saturating_sub(10);
        cells.into_iter().map(|(k, (v, style))| Line::from(vec![Span::styled(format!("{k:<9} "), fg(MUTE)), Span::styled(fit(&v, value_w), style)])).collect()
    };
    f.render_widget(Paragraph::new(rows([("vad", vad), ("silence", silence), ("asr", asr), ("judge", judge), ("agent", agent)], left.width)), left);
    f.render_widget(Paragraph::new(rows([("turn", turn), ("llm", llm), ("tts", tts), ("audio", audio), ("barge-in", barge)], right.width)), right);
}

fn insert_label(kind: InsertKind) -> &'static str {
    match kind {
        InsertKind::Event => "event",
        InsertKind::Speech => "speech",
        InsertKind::Sound => "sound",
    }
}

// ── Conversation ────────────────────────────────────────────────────────────

fn draw_conversation(f: &mut Frame, area: Rect, app: &App) {
    let entries = app.call_record.as_ref().map_or(&[][..], |r| &r.transcript[..]);
    let live = (!app.call_assistant_buf.is_empty()).then_some(app.call_assistant_buf.as_str());
    let lines = if entries.is_empty() && live.is_none() {
        vec![Line::from(Span::styled("Say something. VESPER is listening.", fg(MUTE)))]
    } else {
        transcript_lines(entries, live, area.width as usize)
    };
    // Follow the newest line.
    let skip = lines.len().saturating_sub(area.height as usize);
    f.render_widget(Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()), area);
}

/// The transcript as wrapped lines with a hanging name column. `live` is the
/// reply sentence still streaming; it continues the last `vesper` line.
pub fn transcript_lines(entries: &[TranscriptEntry], live: Option<&str>, width: usize) -> Vec<Line<'static>> {
    let text_w = width.saturating_sub(NAME_W).max(10);
    let mut turns: Vec<(Speaker, String, bool)> = entries.iter().map(|e| (e.speaker.clone(), e.text.clone(), e.interrupted)).collect();
    if let Some(live) = live {
        match turns.last_mut() {
            Some((Speaker::Assistant, text, false)) => {
                text.push(' ');
                text.push_str(live);
            }
            _ => turns.push((Speaker::Assistant, live.to_string(), false)),
        }
    }
    let count = turns.len();
    let mut out = Vec::new();
    for (i, (who, text, interrupted)) in turns.into_iter().enumerate() {
        let (name, color) = match who {
            Speaker::User => ("you", ACCENT),
            Speaker::Assistant => ("vesper", SUCCESS),
            Speaker::Agent => ("agent", WARNING),
        };
        let text_color = if matches!(who, Speaker::Agent) { MUTE } else { TEXT };
        let mut wrapped = wrap(&text, text_w);
        if live.is_some() && i + 1 == count {
            if let Some(last) = wrapped.last_mut() {
                last.push('▍');
            }
        }
        const CUT: &str = "[interrupted]";
        // The tag goes after the text, on its own line when it doesn't fit.
        let tag_inline = interrupted && wrapped.last().is_some_and(|l| l.chars().count() + 2 + CUT.len() <= text_w);
        if interrupted && !tag_inline {
            wrapped.push(String::new());
        }
        let last = wrapped.len() - 1;
        for (j, line) in wrapped.into_iter().enumerate() {
            let label = if j == 0 { format!("{name:<NAME_W$}") } else { " ".repeat(NAME_W) };
            let mut spans = vec![Span::styled(label, bold(color)), Span::styled(line, fg(text_color))];
            if interrupted && j == last {
                spans.push(Span::styled(if tag_inline { format!("  {CUT}") } else { CUT.to_string() }, fg(MUTE)));
            }
            out.push(Line::from(spans));
        }
    }
    out
}

/// Greedy word wrap; words longer than `width` are split.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        while word.len() > width {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            lines.push(word.drain(..width).collect());
        }
        let len = cur.chars().count();
        if len > 0 && len + 1 + word.len() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.extend(word);
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

// ── Latency ─────────────────────────────────────────────────────────────────

/// The last turn's timings, most important first; items that don't fit
/// `width` are left out rather than cut.
fn latency_line(snap: &Snapshot, width: usize) -> Line<'static> {
    let l = &snap.latency;
    if l.response.is_none() && l.asr.is_none() {
        return Line::from(Span::styled("measured from the first reply", fg(MUTE)));
    }
    let items = [("response", l.response), ("turn detect", l.turn_detect), ("asr", l.asr), ("llm", l.llm_first_token), ("audio", l.first_audio)];
    let mut spans = Vec::new();
    let mut used = 0;
    for (i, (name, v)) in items.into_iter().enumerate() {
        let value = v.map_or("—".to_string(), ms_label);
        let gap = if i > 0 { 3 } else { 0 };
        let w = gap + name.len() + 1 + value.chars().count();
        if used + w > width {
            break;
        }
        used += w;
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(format!("{name} "), fg(MUTE)));
        spans.push(Span::styled(value, if v.is_none() { fg(MUTE) } else if i == 0 { bold(TEXT) } else { fg(TEXT) }));
    }
    Line::from(spans)
}

fn ms_label(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", ms as f64 / 1_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interrupted_tag_never_overflows() {
        let entry = |text: &str| TranscriptEntry { at: chrono::Utc::now(), speaker: Speaker::Assistant, text: text.into(), interrupted: true, aside: false, floating: false, filler: false, from_ms: None, to_ms: None };
        let width = NAME_W + 20;
        for text in ["short", "exactly twenty chars", "a reply long enough to wrap twice here"] {
            for line in transcript_lines(&[entry(text)], None, width) {
                assert!(line.width() <= width, "{line:?}");
            }
        }
    }

    #[test]
    fn wrap_breaks_on_words_and_splits_long_ones() {
        assert_eq!(wrap("the quick brown fox", 9), ["the quick", "brown fox"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 5), [""]);
    }

    #[test]
    fn waveform_bars_rise_from_a_baseline_and_are_right_aligned() {
        // Three cells; only the newest sample is loud (full scale).
        let levels: VecDeque<f32> = [0.0, 0.2].into_iter().collect();
        let rows = bar_wave(&levels, 3, 2);
        assert_eq!(rows, ["  █", "▁▁█"]);
    }
}
