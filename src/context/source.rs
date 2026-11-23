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
    ("session", "The instruction for this session"),
    ("context", "The current context: summary, recalled turns and the interruption note"),
    ("summary", "Summary of the earlier conversation"),
    ("recall", "Earlier turns that match what the user just said"),
    ("interruption", "What the user heard before interrupting the last reply"),
];

/// `template` filled (see [`crate::template`]): `@name`s, `@( )?{…}:{…}`,
/// `for_each` and methods. A name `value` doesn't know stays as it is. A
/// template that doesn't parse (or fails) fills only its plain `@name`s.
pub fn expand_values(template: &str, value: &dyn Fn(&str) -> Option<serde_json::Value>) -> String {
    match crate::template::render(template, value) {
        Ok(text) => text,
        Err(e) => {
            tracing::warn!(target: "context", "template: {e}");
            plain(template, &|path| {
                let mut parts = path.split('.');
                let mut v = value(parts.next()?)?;
                for p in parts {
                    v = v.get(p)?.clone();
                }
                Some(crate::template::as_text(&v))
            })
        }
    }
}

/// [`expand_values`] with text values.
pub fn expand(template: &str, value: &dyn Fn(&str) -> Option<String>) -> String {
    expand_values(template, &|n| value(n).map(serde_json::Value::String))
}

/// Each known `@name` (or `@name.field`) replaced, nothing more. Anything else
/// stays as it is (an email address: `@` after a letter or digit is not a variable).
fn plain(template: &str, value: &dyn Fn(&str) -> Option<String>) -> String {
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
    crate::template::names(&v.config.system_instruction).iter().any(|n| n == name)
}

/// The modules a template can read, all alike: each has a `name` and a
/// `guide` (what the LLM should know about it; the module on its own reads as
/// its guide), and its own fields.
pub const MODULES: &[(&str, &str)] = &[
    ("tts", "The text to speech model: name, guide, provider, model"),
    ("voice", "VESPER's voice: name, guide, id"),
    ("llm", "The LLM: name, guide, provider, model"),
    ("stt", "The transcriber: name, guide, provider, model"),
    ("judge", "System 1: name, guide, provider, model; true in {@judge ? …} while it is on"),
    ("flow", "The call flow the call follows: name, guide; true in {@flow ? …} while a call follows one"),
    ("tools", "The tools: name, guide, list, names, count; true in {@tools ? …} while any is on"),
    ("now", "The time: name, guide, iso, date, time, weekday, timezone"),
];
/// How to write for the voice: the model's `@tts.guide` and the voice's own `@voice.guide`.
fn voice_writing(v: &ContextView<'_>, depth: usize) -> String {
    let field = |m: &str, f: &str| prompt_value(v, m, depth).and_then(|x| x.get(f).map(crate::template::as_text)).unwrap_or_default();
    [field("tts", "guide"), field("voice", "guide")].into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// `text` filled once per item of a list (`@item`, `@index` from 1), as a
/// loop's preview shows it: `1 → …` a line.
pub fn preview_each(config: &ContextConfig, text: &str, items: &[serde_json::Value]) -> Result<String, String> {
    let (turns, recall) = (VecDeque::new(), Recall::default());
    let v = ContextView { query: "", turns: &turns, summary: "", recall: &recall, config };
    let lines = items.iter().enumerate().map(|(i, item)| {
        crate::template::preview(text, &|n| match n {
            "item" => Some(item.clone()),
            "index" => Some(serde_json::json!(i + 1)),
            _ => prompt_value(&v, n, 0),
        })
        .map(|t| format!("{} → {t}", i + 1))
    });
    lines.collect::<Result<Vec<_>, _>>().map(|l| l.join("\n"))
}

/// What each of the user's variables and each module stands for now (for
/// prompts filled elsewhere, like System 1's).
pub fn values(config: &ContextConfig) -> serde_json::Map<String, serde_json::Value> {
    let (turns, recall) = (VecDeque::new(), Recall::default());
    let v = ContextView { query: "", turns: &turns, summary: "", recall: &recall, config };
    let names = config.variables.iter().map(|x| x.name.as_str()).chain(MODULES.iter().map(|(n, _)| *n));
    names.filter_map(|n| Some((n.to_string(), prompt_value(&v, n, 0)?))).collect()
}

/// `text` filled as the system prompt fills it, before a call (empty history):
/// what the editors preview.
pub fn preview(config: &ContextConfig, text: &str) -> Result<String, String> {
    let (turns, recall) = (VecDeque::new(), Recall::default());
    let v = ContextView { query: "", turns: &turns, summary: "", recall: &recall, config };
    crate::template::preview(text, &|n| prompt_value(&v, n, 0))
}

/// A name in the system prompt: a built-in section, the user's variable
/// (text ones filled as templates themselves), or a setting.
fn prompt_value(v: &ContextView<'_>, name: &str, depth: usize) -> Option<serde_json::Value> {
    let text = |s: Option<String>| Some(serde_json::Value::String(s.unwrap_or_default()));
    match name {
        "charter" => return text(Some(Charter::default().0)),
        "session" => return text(Some(v.config.session_instruction.trim().to_string())),
        "summary" => return text(summary_section(v)),
        "recall" => return text(recall_section(v)),
        "interruption" => return text(interruption_section(v)),
        "context" => return text(Some([summary_section(v), recall_section(v), interruption_section(v)].into_iter().flatten().collect::<Vec<_>>().join("\n\n"))),
        _ => {}
    }
    if let Some(var) = v.config.variables.iter().find(|x| x.name == name) {
        return Some(match var.typed() {
            serde_json::Value::String(s) if depth < 4 && s.contains('@') => serde_json::Value::String(expand_values(&s, &|n| prompt_value(v, n, depth + 1))),
            other => other,
        });
    }
    if name == "tts_guide" {
        return Some(serde_json::Value::String(voice_writing(v, depth))); // the old name of @tts.tags with @voice.guide
    }
    if name == "now" {
        let now = chrono::Local::now();
        let date = now.format("%A %-d %B %Y, %H:%M").to_string();
        return Some(serde_json::json!({ "name": "now", "guide": format!("It is {date}."), "iso": now.to_rfc3339(), "date": now.format("%Y-%m-%d").to_string(), "time": now.format("%H:%M").to_string(), "weekday": now.format("%A").to_string(), "timezone": now.format("%:z").to_string() }));
    }
    // A module: its values, each text one that names others (`@voice.name`)
    // filled — its own fields by the module as it is.
    let module = v.config.settings.get(name)?.clone();
    let serde_json::Value::Object(fields) = &module else { return Some(module) };
    if depth >= 4 || !fields.values().any(|x| x.as_str().is_some_and(|s| s.contains('@'))) {
        return Some(module);
    }
    let filled = fields
        .iter()
        .map(|(k, x)| match x.as_str() {
            Some(s) if s.contains('@') => (k.clone(), serde_json::Value::String(expand_values(s, &|n| if n == name { Some(module.clone()) } else { prompt_value(v, n, depth + 1) }))),
            _ => (k.clone(), x.clone()),
        })
        .collect();
    Some(serde_json::Value::Object(filled))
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
        let prompt = expand_values(&v.config.system_instruction, &|name| prompt_value(v, name, 0));
        // The voice's guide follows the prompt unless the prompt places it.
        let guide = if named(v, "tts") || named(v, "voice") || named(v, "tts_guide") { String::new() } else { voice_writing(v, 0) };
        non_empty(tidy(&format!("{}\n\n{}", prompt.trim(), guide.trim())))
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
        let (turns, mut config) = (VecDeque::new(), ContextConfig { settings: serde_json::json!({ "tts": { "guide": "\n\nGUIDE" }, "voice": { "guide": "" } }), ..Default::default() });
        config.system_instruction = "Be kind.".into();
        let v = ContextView { query: "", turns: &turns, summary: "they like tea", recall: &recall, config: &config };
        assert_eq!(SystemPrompt.render(&v).await.unwrap(), "Be kind.\n\nGUIDE", "not named: the guide follows the prompt");
        assert!(RollingSummary.render(&v).await.is_some(), "not named: its own section");

        let mut named_cfg = config.clone();
        named_cfg.system_instruction = "@tts.guide\nBe kind.\n@context".into();
        named_cfg.settings = serde_json::json!({ "tts": { "guide": "GUIDE" } });
        let v = ContextView { config: &named_cfg, ..v };
        let got = SystemPrompt.render(&v).await.unwrap();
        assert_eq!(got, "GUIDE\nBe kind.\nSummary of the earlier conversation: they like tea");
        assert!(RollingSummary.render(&v).await.is_none(), "named: not added again");

        let mut own = config.clone();
        own.settings = serde_json::Value::Null;
        own.variables = vec![crate::context::config::PromptVariable { name: "shop".into(), value: "Bean Street Coffee".into(), ..Default::default() }];
        own.system_instruction = "You work at @shop.\n\n@session\n\n\n@interruption\n\nBe kind.".into();
        let v = ContextView { config: &own, ..v };
        assert_eq!(SystemPrompt.render(&v).await.unwrap(), "You work at Bean Street Coffee.\n\nBe kind.", "the user's own, and empty ones leave no gaps");

        // Conditions on the settings; a variable may itself be a template, and override the guide.
        let mut cond = config.clone();
        cond.tts_guide = "BUILT-IN".into();
        cond.settings = serde_json::json!({ "tts": { "model": "s2.1-pro", "guide": "BUILT-IN" }, "flow": "" });
        cond.settings = serde_json::json!({ "tts": { "name": "s2.1-pro", "model": "s2.1-pro", "guide": "BUILT-IN" }, "voice": { "name": "Puck", "guide": "Warm." }, "flow": { "name": "", "guide": "" }, "tools": { "name": "tools", "list": "- weather: today", "guide": "Call tools well.", "count": 1 } });
        cond.variables = vec![crate::context::config::PromptVariable { name: "menu".into(), kind: "list".into(), value: "[\"tea\", \"cake\"]".into() }];
        cond.system_instruction = "We sell @menu.length() things: @menu.for_each(i, m){@m.upper()@(i < menu.length() - 1)?{, }}.\n@(flow.name)?{Follow the flow.}:{Just chat.}\n@(tts.model == \"drama-3\")?{Drama rules.}:{@voice.guide plus mine}\n@tools".into();
        let v = ContextView { config: &cond, ..v };
        assert_eq!(SystemPrompt.render(&v).await.unwrap(), "We sell 2 things: TEA, CAKE.\nJust chat.\nWarm. plus mine\nCall tools well.", "a module on its own reads as its guide");
    }
}
