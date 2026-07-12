//! Text-editor primitives for the modal field editor.
//!
//! Provides:
//!   * `EditBuffer`     — value + cursor + viewport-scroll + error state
//!   * `FieldKind`      — what the field accepts (text, int, float, path, …)
//!   * `Action`         — high-level operation parsed from a `KeyEvent`
//!   * helpers to operate on UTF-8 strings at char boundaries
//!
//! The buffer is single-line. Cursor positions are **byte offsets** that
//! always sit on a `char` boundary. The view-scroll is in **chars** so we
//! never split a grapheme on render.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;

use super::app::EditTarget;

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        if let Some(home) = dirs::home_dir() { return home; }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() { return home.join(rest); }
    }
    PathBuf::from(raw)
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    /// Any string. Empty allowed.
    Text,
    /// Non-empty string.
    NonEmptyText,
    /// Single character / short identifier (used for things like Kokoro
    /// language codes which are one char wide).
    ShortCode,
    /// Unsigned 64-bit integer.
    Uint,
    /// Floating point, no range constraint.
    Float,
    /// Floating point inside [min, max] inclusive.
    FloatRange(f64, f64),
    /// File system path. When `must_exist = true`, the path is checked.
    Path { must_exist: bool },
    /// Boolean (true/false/yes/no/on/off/1/0).
    Boolean,
}

impl FieldKind {
    /// Validate `value` against this kind. Returns `Ok` if the user is allowed
    /// to commit, `Err(message)` if not.
    pub fn validate(&self, value: &str) -> Result<(), String> {
        let trimmed = value.trim();
        match self {
            FieldKind::Text => Ok(()),
            FieldKind::NonEmptyText => {
                if trimmed.is_empty() {
                    Err("must not be empty".into())
                } else {
                    Ok(())
                }
            }
            FieldKind::ShortCode => {
                if trimmed.is_empty() {
                    Err("must not be empty".into())
                } else if trimmed.len() > 16 {
                    Err(format!("too long ({} chars; max 16)", trimmed.len()))
                } else {
                    Ok(())
                }
            }
            FieldKind::Uint => trimmed
                .parse::<u64>()
                .map(|_| ())
                .map_err(|_| format!("`{trimmed}` is not a non-negative integer")),
            FieldKind::Float => trimmed
                .parse::<f64>()
                .map(|_| ())
                .map_err(|_| format!("`{trimmed}` is not a number")),
            FieldKind::FloatRange(min, max) => match trimmed.parse::<f64>() {
                Err(_) => Err(format!("`{trimmed}` is not a number")),
                Ok(v) if v < *min || v > *max => {
                    Err(format!("must be between {min} and {max} (got {v})"))
                }
                Ok(_) => Ok(()),
            },
            FieldKind::Path { must_exist } => {
                if trimmed.is_empty() {
                    return Err("path must not be empty".into());
                }
                if *must_exist {
                    let expanded = expand_tilde(trimmed);
                    if !expanded.exists() {
                        return Err(format!("path does not exist: {}", expanded.display()));
                    }
                }
                Ok(())
            }
            FieldKind::Boolean => match trimmed.to_ascii_lowercase().as_str() {
                "true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0" | "y" | "n" => Ok(()),
                _ => Err(format!(
                    "`{trimmed}` is not a boolean (use true/false, yes/no, on/off, or 1/0)"
                )),
            },
        }
    }

    /// Hint string shown beneath the input.
    pub fn hint(&self) -> &'static str {
        match self {
            FieldKind::Text => "text",
            FieldKind::NonEmptyText => "text (required)",
            FieldKind::ShortCode => "short code",
            FieldKind::Uint => "integer ≥ 0",
            FieldKind::Float => "number",
            FieldKind::FloatRange(_, _) => "number (bounded)",
            FieldKind::Path { must_exist: true } => "path to an existing file",
            FieldKind::Path { must_exist: false } => "filesystem path",
            FieldKind::Boolean => "true / false",
        }
    }
}

#[derive(Debug, Clone)]
pub struct EditBuffer {
    pub label: String,
    pub value: String,
    /// Byte offset of the cursor in `value`. Always on a char boundary.
    pub cursor: usize,
    /// Chars to skip from the left when rendering, so the cursor stays visible.
    pub scroll: usize,
    pub commit: EditTarget,
    pub kind: FieldKind,
    /// Validation error from the most recent commit attempt.
    pub error: Option<String>,
}

impl EditBuffer {
    pub fn new(label: String, value: String, commit: EditTarget, kind: FieldKind) -> Self {
        let cursor = value.len();
        Self { label, value, cursor, scroll: 0, commit, kind, error: None }
    }

    /// Number of chars in `value` (NOT bytes).
    pub fn char_count(&self) -> usize {
        self.value.chars().count()
    }

    /// Char-index of the cursor (NOT byte index). For rendering.
    pub fn cursor_chars(&self) -> usize {
        self.value[..self.cursor].chars().count()
    }

    /// Move scroll so the cursor lands inside `content_width` chars.
    pub fn adjust_scroll(&mut self, content_width: usize) {
        let cur = self.cursor_chars();
        if cur < self.scroll {
            self.scroll = cur;
        } else if cur >= self.scroll + content_width {
            self.scroll = cur + 1 - content_width;
        }
        // Don't scroll past the end either.
        let total = self.char_count();
        if total < self.scroll {
            self.scroll = total;
        }
    }

    /// Return `(visible_text, visible_cursor_offset)` for rendering. The
    /// visible substring is `content_width` chars (clipped to value length).
    pub fn visible(&self, content_width: usize) -> (String, usize) {
        let chars: Vec<char> = self.value.chars().collect();
        let start = self.scroll.min(chars.len());
        let end = (start + content_width).min(chars.len());
        let visible: String = chars[start..end].iter().collect();
        let visible_cursor = self.cursor_chars().saturating_sub(self.scroll);
        (visible, visible_cursor)
    }
}

// ── Key → high-level edit action ────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
pub enum Action {
    Insert(char),
    MoveLeft,
    MoveRight,
    MoveWordLeft,
    MoveWordRight,
    MoveLineStart,
    MoveLineEnd,
    DeleteLeft,
    DeleteRight,
    DeleteWordLeft,
    DeleteToLineStart,
    DeleteToLineEnd,
    Commit,
    Cancel,
    /// Unknown / unhandled key — caller can ignore.
    Noop,
}

pub fn parse_action(ev: KeyEvent) -> Action {
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let alt = ev.modifiers.contains(KeyModifiers::ALT);
    let shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let _ = shift;

    match ev.code {
        KeyCode::Esc => Action::Cancel,
        KeyCode::Enter => Action::Commit,

        KeyCode::Left if alt || ctrl => Action::MoveWordLeft,
        KeyCode::Right if alt || ctrl => Action::MoveWordRight,
        KeyCode::Left => Action::MoveLeft,
        KeyCode::Right => Action::MoveRight,

        KeyCode::Home => Action::MoveLineStart,
        KeyCode::End => Action::MoveLineEnd,

        KeyCode::Backspace if alt || ctrl => Action::DeleteWordLeft,
        KeyCode::Backspace => Action::DeleteLeft,

        KeyCode::Delete if alt || ctrl => Action::DeleteWordLeft, // best-effort
        KeyCode::Delete => Action::DeleteRight,

        // Readline / emacs bindings.
        KeyCode::Char('a') if ctrl => Action::MoveLineStart,
        KeyCode::Char('e') if ctrl => Action::MoveLineEnd,
        KeyCode::Char('b') if ctrl => Action::MoveLeft,
        KeyCode::Char('f') if ctrl => Action::MoveRight,
        KeyCode::Char('b') if alt => Action::MoveWordLeft,
        KeyCode::Char('f') if alt => Action::MoveWordRight,

        KeyCode::Char('h') if ctrl => Action::DeleteLeft,
        KeyCode::Char('d') if ctrl => Action::DeleteRight,
        KeyCode::Char('w') if ctrl => Action::DeleteWordLeft,
        KeyCode::Char('u') if ctrl => Action::DeleteToLineStart,
        KeyCode::Char('k') if ctrl => Action::DeleteToLineEnd,

        KeyCode::Char(c) if !ctrl => Action::Insert(c),

        _ => Action::Noop,
    }
}

// ── Buffer mutators ─────────────────────────────────────────────────────────

pub fn apply(buf: &mut EditBuffer, action: Action) -> bool {
    // Returns true if the buffer changed in a way that warrants redraw scroll.
    match action {
        Action::Insert(c) => {
            buf.value.insert(buf.cursor, c);
            buf.cursor += c.len_utf8();
            buf.error = None;
            true
        }
        Action::MoveLeft => {
            buf.cursor = prev_char_boundary(&buf.value, buf.cursor);
            true
        }
        Action::MoveRight => {
            buf.cursor = next_char_boundary(&buf.value, buf.cursor);
            true
        }
        Action::MoveWordLeft => {
            buf.cursor = prev_word_boundary(&buf.value, buf.cursor);
            true
        }
        Action::MoveWordRight => {
            buf.cursor = next_word_boundary(&buf.value, buf.cursor);
            true
        }
        Action::MoveLineStart => {
            buf.cursor = 0;
            true
        }
        Action::MoveLineEnd => {
            buf.cursor = buf.value.len();
            true
        }
        Action::DeleteLeft => {
            let new_pos = prev_char_boundary(&buf.value, buf.cursor);
            if new_pos < buf.cursor {
                buf.value.drain(new_pos..buf.cursor);
                buf.cursor = new_pos;
                buf.error = None;
                true
            } else {
                false
            }
        }
        Action::DeleteRight => {
            let end = next_char_boundary(&buf.value, buf.cursor);
            if end > buf.cursor {
                buf.value.drain(buf.cursor..end);
                buf.error = None;
                true
            } else {
                false
            }
        }
        Action::DeleteWordLeft => {
            let new_pos = prev_word_boundary(&buf.value, buf.cursor);
            if new_pos < buf.cursor {
                buf.value.drain(new_pos..buf.cursor);
                buf.cursor = new_pos;
                buf.error = None;
                true
            } else {
                false
            }
        }
        Action::DeleteToLineStart => {
            buf.value.drain(0..buf.cursor);
            buf.cursor = 0;
            buf.error = None;
            true
        }
        Action::DeleteToLineEnd => {
            buf.value.truncate(buf.cursor);
            buf.error = None;
            true
        }
        // Commit + Cancel are handled by the caller.
        Action::Commit | Action::Cancel | Action::Noop => false,
    }
}

// ── UTF-8 boundary helpers ──────────────────────────────────────────────────

fn prev_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx == 0 { return 0; }
    idx -= 1;
    while idx > 0 && !s.is_char_boundary(idx) { idx -= 1; }
    idx
}

fn next_char_boundary(s: &str, mut idx: usize) -> usize {
    let len = s.len();
    if idx >= len { return len; }
    idx += 1;
    while idx < len && !s.is_char_boundary(idx) { idx += 1; }
    idx
}

/// Whitespace + `/`, `\`, `:` are treated as word separators so path editing
/// feels right (Ctrl-Left jumps one path component).
fn is_word_char(c: char) -> bool {
    !(c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '.' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '<' | '>' | '|'))
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = prev_char_boundary(s, idx);
    // Skip trailing non-word chars (move out of any whitespace/separators).
    while i > 0 {
        let c = s[..i].chars().next_back().unwrap();
        if is_word_char(c) { break; }
        i -= c.len_utf8();
    }
    // Now skip the actual word.
    while i > 0 {
        let c = s[..i].chars().next_back().unwrap();
        if !is_word_char(c) { break; }
        i -= c.len_utf8();
    }
    i
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = idx;
    // Skip word chars first.
    while i < len {
        let rest = &s[i..];
        let c = rest.chars().next().unwrap();
        if !is_word_char(c) { break; }
        i += c.len_utf8();
    }
    // Then skip separators.
    while i < len {
        let rest = &s[i..];
        let c = rest.chars().next().unwrap();
        if is_word_char(c) { break; }
        i += c.len_utf8();
    }
    i
}
