//! Text preprocessing for livekit/turn-detector.
//!
//! The model card specifies:
//!   1. NFKC unicode normalisation.
//!   2. Lowercase.
//!   3. Strip punctuation **preserving apostrophes and hyphens**.
//!   4. Collapse whitespace.
//!
//! After cleaning, turns are formatted with the Qwen chat template:
//!
//! ```text
//! <|im_start|>user
//! hello there<|im_end|>
//! <|im_start|>assistant
//! hi, how can i help?<|im_end|>
//! <|im_start|>user
//! my phone number is
//! ```
//!
//! Crucially, the **last user turn omits the trailing `<|im_end|>`** — the
//! model is asked to predict whether that token follows next.

use std::sync::OnceLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

/// Clean a single transcript turn per the model card recipe.
pub fn clean(text: &str) -> String {
    let nfkc: String = text.nfkc().collect();
    let lower = nfkc.to_lowercase();
    let stripped = punct_re().replace_all(&lower, " ");
    let collapsed = ws_re().replace_all(&stripped, " ");
    collapsed.trim().to_string()
}

/// Build the Qwen chat-formatted prompt from the alternating-role transcript.
///
/// `turns` are in chronological order. We assume strict user/assistant
/// alternation starting with `user`. If the count is odd, the last turn is
/// the user's current (in-progress) utterance — that one omits `<|im_end|>`.
/// If the count is even, the trailing turn is the assistant's reply; we
/// still close it normally and prompt a fresh user turn (rare path).
pub fn render_chat(turns: &[String]) -> String {
    let mut out = String::new();
    let n = turns.len();
    for (i, raw) in turns.iter().enumerate() {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        let cleaned = clean(raw);
        out.push_str("<|im_start|>");
        out.push_str(role);
        out.push('\n');
        out.push_str(&cleaned);
        let is_last_user = i + 1 == n && role == "user";
        if !is_last_user {
            out.push_str("<|im_end|>\n");
        }
    }
    // If there is no trailing user turn at all (e.g. zero turns or last was
    // assistant), append an empty user prompt so the model has something to
    // predict against. This path is rare but defensive.
    if turns.is_empty() || turns.len().is_multiple_of(2) {
        out.push_str("<|im_start|>user\n");
    }
    out
}

fn punct_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    // Strip everything in the Unicode punctuation class except apostrophe (\u{27})
    // and hyphen-minus (\u{2D}). Use the `\p{P}` Unicode category supported by
    // the `regex` crate when the `unicode` feature is enabled (default).
    R.get_or_init(|| Regex::new(r"[^\p{L}\p{N}\s'\-]").unwrap())
}

fn ws_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\s+").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_strips_punct_keeps_apostrophes() {
        assert_eq!(clean("Hello, world!"), "hello world");
        assert_eq!(clean("Don't stop."), "don't stop");
        assert_eq!(clean("State-of-the-art tech."), "state-of-the-art tech");
    }

    #[test]
    fn clean_nfkc_lowercase() {
        // NFKC turns the full-width Latin "Ｈello" into ASCII "hello"
        assert_eq!(clean("Ｈello"), "hello");
    }

    #[test]
    fn render_omits_trailing_im_end_for_user() {
        let turns = vec!["Hello".to_string()];
        let s = render_chat(&turns);
        assert!(s.contains("<|im_start|>user"));
        assert!(s.ends_with("hello"));
        assert!(!s.ends_with("<|im_end|>\n"));
    }

    #[test]
    fn render_alternates_roles() {
        let turns = vec![
            "What's the weather?".to_string(),
            "It's sunny.".to_string(),
            "Thanks".to_string(),
        ];
        let s = render_chat(&turns);
        assert!(s.contains("<|im_start|>user\nwhat's the weather"));
        assert!(s.contains("<|im_start|>assistant\nit's sunny<|im_end|>"));
        // Last user turn should not be closed.
        assert!(s.trim_end().ends_with("thanks"));
    }
}
