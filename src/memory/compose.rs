//! # `memory::compose` — assemble the token-budgeted [`ChatPrompt`]
//!
//! ```text
//! system:   charter ▸ talking contract ▸ system prompt ▸ session overlay
//!           ▸ rolling summary ▸ recalled excerpts ▸ interruption note
//! messages: working-set turns (oldest trimmed first to fit) ▸ current user turn
//! ```
//!
//! The system block and the current turn are always present; the verbatim
//! history is the elastic part that absorbs the budget. Consecutive messages
//! of the same role are merged so strict chat templates (which require
//! alternating roles) always accept the result.

use crate::traits::{ChatMessage, ChatPrompt, Role};

/// Rough token estimate (~4 chars per token, rounded up) — deliberately a
/// slight over-estimate so the budget errs toward headroom.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Everything compose needs, borrowed from the Engram actor.
pub struct ComposeInput<'a> {
    /// Ordered system sections; empty ones are skipped.
    pub system: &'a [&'a str],
    /// Working-set history, oldest first.
    pub history: &'a [ChatMessage],
    pub current_user: &'a str,
    pub budget_tokens: usize,
}

pub fn compose(input: &ComposeInput) -> ChatPrompt {
    let system = input
        .system
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");

    let fixed = estimate_tokens(&system) + estimate_tokens(input.current_user);
    let mut room = input.budget_tokens.saturating_sub(fixed);

    // Keep the most recent history that fits.
    let mut kept = 0;
    for m in input.history.iter().rev() {
        let cost = estimate_tokens(&m.content) + 1;
        if cost > room {
            break;
        }
        room -= cost;
        kept += 1;
    }
    let start = input.history.len() - kept;

    let mut messages: Vec<ChatMessage> = Vec::with_capacity(kept + 1);
    let turns = input.history[start..].iter().cloned().chain([ChatMessage::user(input.current_user)]);
    for m in turns {
        match messages.last_mut() {
            Some(last) if last.role == m.role => {
                last.content.push('\n');
                last.content.push_str(&m.content);
            }
            _ => messages.push(m),
        }
    }
    // A conversation must open with the user.
    if messages.first().is_some_and(|m| m.role == Role::Assistant) {
        messages.remove(0);
    }
    ChatPrompt { system, messages }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist(n: usize) -> Vec<ChatMessage> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    ChatMessage::user(format!("question {i} with some padding text"))
                } else {
                    ChatMessage::assistant(format!("answer {i} with some padding text"))
                }
            })
            .collect()
    }

    #[test]
    fn always_has_system_and_current_turn_last() {
        let p = compose(&ComposeInput { system: &["charter", "", "prompt"], history: &[], current_user: "hi", budget_tokens: 1000 });
        assert_eq!(p.system, "charter\n\nprompt");
        assert_eq!(p.messages, vec![ChatMessage::user("hi")]);
    }

    #[test]
    fn tight_budget_drops_oldest_history_first() {
        let h = hist(50);
        let p = compose(&ComposeInput { system: &["charter"], history: &h, current_user: "now?", budget_tokens: 120 });
        let all: String = p.messages.iter().map(|m| m.content.as_str()).collect();
        assert!(all.contains("answer 49"));
        assert!(!all.contains("question 0 "));
        assert_eq!(p.messages.last().unwrap().content.lines().last(), Some("now?"));
    }

    #[test]
    fn roles_alternate_and_start_with_user() {
        // History that starts with an assistant turn and ends with a user turn
        // (e.g. a turn interrupted before any audio was heard).
        let h = vec![ChatMessage::assistant("orphan"), ChatMessage::user("first"), ChatMessage::assistant("reply"), ChatMessage::user("unanswered")];
        let p = compose(&ComposeInput { system: &[], history: &h, current_user: "again", budget_tokens: 1000 });
        assert_eq!(p.messages[0].role, Role::User);
        for w in p.messages.windows(2) {
            assert_ne!(w[0].role, w[1].role);
        }
        assert_eq!(p.messages.last().unwrap().content, "unanswered\nagain");
    }
}
