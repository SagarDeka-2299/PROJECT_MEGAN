//! # `context::source` — pluggable context sources
//!
//! Every non-conversation part of a prompt comes from a [`ContextSource`]. The
//! engine asks each source, in order, for its section of the system block; a
//! source that has nothing to say returns `None`. Add your own (user profile,
//! retrieved documents, device state…) with
//! [`ContextEngine::spawn_with`](crate::context::ContextEngine::spawn_with).
//!
//! Built-in order: charter ▸ system prompt ▸ session instruction ▸ *your
//! sources* ▸ rolling summary ▸ recalled excerpts ▸ interruption note.

use std::collections::VecDeque;

use async_trait::async_trait;

use crate::context::charter::{Constitution, TALKING_DIRECTIVE};
use crate::context::config::ContextConfig;
use crate::context::engine::TurnRecord;
use crate::context::recall::Recall;

/// Read-only view of the engine's state handed to every source.
pub struct ContextView<'a> {
    /// What the user just said (empty when composing history only).
    pub query: &'a str,
    /// Settled turns in the working set, oldest first.
    pub turns: &'a VecDeque<TurnRecord>,
    /// Rolling summary of turns folded out of the working set.
    pub summary: &'a str,
    pub recall: &'a Recall,
    pub config: &'a ContextConfig,
}

/// One contributor to the system block of every prompt.
#[async_trait]
pub trait ContextSource: Send + Sync {
    /// Stable name for logs.
    fn name(&self) -> &str;
    /// This source's section for the next prompt, or `None`.
    async fn render(&self, view: &ContextView<'_>) -> Option<String>;
}

/// What the system prompt template can name as `@name`: (name, what it is).
/// A section the template names goes there, and is not added again elsewhere.
pub const VARIABLES: &[(&str, &str)] = &[
    ("charter", "VESPER's built-in identity and limits (added first if not named)"),
    ("tts_guide", "How to write for the current voice: its tags and rules (added after the prompt if not named)"),
    ("tools", "The tools the LLM can call, with what each does"),
    ("session", "The instruction for this session"),
    ("context", "The current context: summary, recalled turns and the interruption note"),
    ("summary", "Summary of the earlier conversation"),
    ("recall", "Earlier turns that match what the user just said"),
    ("interruption", "What the user heard before interrupting the last reply"),
];

/// `template` with each known `@name` replaced. Anything else stays as it is
/// (an email address: `@` after a letter or digit is not a variable).
pub fn expand(template: &str, value: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find('@') {
        let after_word = rest[..at].chars().next_back().or(out.chars().next_back()).is_some_and(|c| c.is_alphanumeric());
        // `@home.city`: the longest name that is known, or just `@home` of "@home.".
        let len = rest[at + 1..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(rest.len() - at - 1);
        let mut name = rest[at + 1..at + 1 + len].trim_end_matches('.');
        let mut known = None;
        if !after_word {
            loop {
                known = value(name);
                match name.rfind('.') {
                    Some(dot) if known.is_none() => name = &name[..dot],
                    _ => break,
                }
            }
        }
        out.push_str(&rest[..at]);
        match known {
            Some(v) => out.push_str(&v),
            None => out.push_str(&rest[at..at + 1 + name.len()]),
        }
        rest = &rest[at + 1 + name.len()..];
    }
    out.push_str(rest);
    out
}

/// No runs of blank lines (from variables with nothing to say right now).
fn tidy(text: &str) -> String {
    let mut out = text.to_string();
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_string()
}

/// Whether the template names `@name` (so that section goes there).
fn named(v: &ContextView<'_>, name: &str) -> bool {
    let found = std::cell::Cell::new(false);
    expand(&v.config.system_instruction, &|n| {
        if n == name {
            found.set(true);
        }
        None
    });
    found.get()
}

fn summary_section(v: &ContextView<'_>) -> Option<String> {
    non_empty(v.summary.to_string()).map(|s| format!("Summary of the earlier conversation: {s}"))
}

fn recall_section(v: &ContextView<'_>) -> Option<String> {
    let hits = v.recall.search(v.query, v.config.recall_top_k);
    (!hits.is_empty()).then(|| format!("Relevant earlier conversation:\n{}", hits.join("\n")))
}

fn interruption_section(v: &ContextView<'_>) -> Option<String> {
    let t = v.turns.back().filter(|t| t.interrupted)?;
    Some(format!(
        "The user interrupted your previous reply. They heard only: \"{}\". You had planned to \
         continue: \"{}\". Do not repeat what they heard; respond to what they say now.",
        t.assistant, t.unspoken
    ))
}

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// Where the call's conversation state stands.
pub struct ConversationState;

#[async_trait]
impl ContextSource for ConversationState {
    fn name(&self) -> &str {
        "conversation_state"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        v.config.conversation.as_ref().map(|c| c.section())
    }
}

/// The immutable charter plus the spoken-output contract.
pub struct Charter(String);

impl Default for Charter {
    fn default() -> Self {
        Self(format!("{}\n\n{TALKING_DIRECTIVE}", Constitution::default().render()))
    }
}

#[async_trait]
impl ContextSource for Charter {
    fn name(&self) -> &str {
        "charter"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        (!named(v, "charter")).then(|| self.0.clone())
    }
}

/// The operator's system prompt (`ContextConfig::system_instruction`).
pub struct SystemPrompt;

#[async_trait]
impl ContextSource for SystemPrompt {
    fn name(&self) -> &str {
        "system_prompt"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        let prompt = expand(&v.config.system_instruction, &|name| {
            let or_empty = |s: Option<String>| Some(s.unwrap_or_default());
            match name {
                "charter" => Some(Charter::default().0),
                "tts_guide" => Some(v.config.tts_guide.trim().to_string()),
                "tools" => Some(v.config.tools_guide.trim().to_string()),
                "session" => Some(v.config.session_instruction.trim().to_string()),
                "summary" => or_empty(summary_section(v)),
                "recall" => or_empty(recall_section(v)),
                "interruption" => or_empty(interruption_section(v)),
                "context" => Some([summary_section(v), recall_section(v), interruption_section(v)].into_iter().flatten().collect::<Vec<_>>().join("\n\n")),
                other => v.config.variables.iter().find(|x| x.name == other).map(|x| x.value.trim().to_string()),
            }
        });
        let guide = if named(v, "tts_guide") { "" } else { v.config.tts_guide.trim() };
        non_empty(tidy(&format!("{}\n\n{guide}", prompt.trim())))
    }
}

/// The per-session overlay (`ContextConfig::session_instruction`).
pub struct SessionInstruction;

#[async_trait]
impl ContextSource for SessionInstruction {
    fn name(&self) -> &str {
        "session_instruction"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        if named(v, "session") {
            return None;
        }
        non_empty(v.config.session_instruction.clone())
    }
}

/// The rolling summary of older turns.
pub struct RollingSummary;

#[async_trait]
impl ContextSource for RollingSummary {
    fn name(&self) -> &str {
        "rolling_summary"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        if named(v, "summary") || named(v, "context") {
            return None;
        }
        summary_section(v)
    }
}

/// Summarised-away turns that match what the user just said.
pub struct RecalledExcerpts;

#[async_trait]
impl ContextSource for RecalledExcerpts {
    fn name(&self) -> &str {
        "recall"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        if named(v, "recall") || named(v, "context") {
            return None;
        }
        recall_section(v)
    }
}

/// After a barge-in: what was heard and what was left unsaid.
pub struct InterruptionNote;

#[async_trait]
impl ContextSource for InterruptionNote {
    fn name(&self) -> &str {
        "interruption"
    }
    async fn render(&self, v: &ContextView<'_>) -> Option<String> {
        if named(v, "interruption") || named(v, "context") {
            return None;
        }
        interruption_section(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn known_names_expand_and_others_stay() {
        let value = |n: &str| (n == "tts_guide").then(|| "GUIDE".to_string());
        assert_eq!(expand("Write so: @tts_guide.", &value), "Write so: GUIDE.");
        assert_eq!(expand("@unknown and me@tts_guide.com", &value), "@unknown and me@tts_guide.com");
        assert_eq!(expand("end @", &value), "end @");
    }

    #[tokio::test]
    async fn a_named_section_goes_there_and_only_there() {
        let recall = Recall::default();
        let (turns, mut config) = (VecDeque::new(), ContextConfig { tts_guide: "\n\nGUIDE".into(), ..Default::default() });
        config.system_instruction = "Be kind.".into();
        let v = ContextView { query: "", turns: &turns, summary: "they like tea", recall: &recall, config: &config };
        assert_eq!(SystemPrompt.render(&v).await.unwrap(), "Be kind.\n\nGUIDE", "not named: the guide follows the prompt");
        assert!(RollingSummary.render(&v).await.is_some(), "not named: its own section");

        let mut named_cfg = config.clone();
        named_cfg.system_instruction = "@tts_guide\nBe kind.\n@context".into();
        let v = ContextView { config: &named_cfg, ..v };
        let got = SystemPrompt.render(&v).await.unwrap();
        assert_eq!(got, "GUIDE\nBe kind.\nSummary of the earlier conversation: they like tea");
        assert!(RollingSummary.render(&v).await.is_none(), "named: not added again");

        let mut own = config.clone();
        own.tts_guide = String::new();
        own.variables = vec![crate::context::config::PromptVariable { name: "shop".into(), value: "Bean Street Coffee".into() }];
        own.system_instruction = "You work at @shop.\n\n@session\n\n\n@interruption\n\nBe kind.".into();
        let v = ContextView { config: &own, ..v };
        assert_eq!(SystemPrompt.render(&v).await.unwrap(), "You work at Bean Street Coffee.\n\nBe kind.", "the user's own, and empty ones leave no gaps");
    }
}
