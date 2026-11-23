//! # `context::config` — context engine configuration

use crate::error::{Fault, VesperResult};

/// A value the user named, to reuse in the system prompt as `@name`.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptVariable {
    pub name: String,
    /// `text` (or empty), `number`, `boolean`, `list` or `map` (JSON for the last two).
    pub kind: String,
    /// Text may itself be a template (conditions, other `@name`s).
    pub value: String,
}

impl PromptVariable {
    /// Its value as its kind says; text as written (not filled).
    pub fn typed(&self) -> serde_json::Value {
        use serde_json::Value;
        let raw = self.value.trim();
        match self.kind.as_str() {
            "number" => raw.parse::<f64>().map(|f| serde_json::json!(f)).unwrap_or(Value::Null),
            "boolean" => Value::Bool(matches!(raw.to_lowercase().as_str(), "true" | "yes" | "1" | "on")),
            "list" | "map" => serde_json::from_str(raw).unwrap_or(Value::Null),
            _ => Value::String(raw.to_string()),
        }
    }

    /// What is wrong with it, if anything.
    pub fn check(&self) -> Result<(), String> {
        let n = &self.name;
        let raw = self.value.trim();
        match self.kind.as_str() {
            "" | "text" => crate::template::check(raw).map_err(|e| format!("@{n}: {e}")),
            "number" if raw.is_empty() || raw.parse::<f64>().is_ok() => Ok(()),
            "number" => Err(format!("@{n} must be a number")),
            "boolean" => Ok(()),
            "list" if raw.is_empty() || serde_json::from_str::<serde_json::Value>(raw).is_ok_and(|v| v.is_array()) => Ok(()),
            "list" => Err(format!("@{n} must be a JSON list, like [\"a\", \"b\"]")),
            "map" if raw.is_empty() || serde_json::from_str::<serde_json::Value>(raw).is_ok_and(|v| v.is_object()) => Ok(()),
            "map" => Err(format!("@{n} must be a JSON map, like {{\"key\": \"value\"}}")),
            k => Err(format!("@{n}: no kind `{k}` (text, number, boolean, list or map)")),
        }
    }
}

/// Configuration of the per-session [`ContextEngine`](crate::context::ContextEngine).
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextConfig {
    /// The operator's system prompt template, layered after the built-in
    /// charter. May name [`VARIABLES`](crate::context::source::VARIABLES) as `@name`.
    pub system_instruction: String,
    /// Per-session overlay on top of `system_instruction` (may be empty).
    pub session_instruction: String,
    /// Verbatim turns kept in context before the head is summarised.
    pub working_set_max_turns: usize,
    /// Oldest turns folded into the rolling summary per compaction.
    pub head_compact_turns: usize,
    /// Token budget for the composed prompt (estimated at ~4 chars/token).
    pub compose_budget_tokens: usize,
    /// Compacted turns pulled back from recall per compose.
    pub recall_top_k: usize,
    /// Soft length cap for the rolling summary.
    pub summary_target_chars: usize,
    /// Actor mailbox depth.
    pub channel_capacity: usize,
    /// The user's own `@name`s for the system prompt.
    pub variables: Vec<PromptVariable>,
    /// The built-in guide of the voice in use (`@tts.guide`; `@tts_guide`
    /// when no variable of that name says otherwise), set for each call.
    #[serde(skip)]
    pub tts_guide: String,
    /// The modules templates read (`@tts.guide`, `@llm.model`, `@flow.name`,
    /// `@tools`, …: see `source::MODULES`), set for each call.
    #[serde(skip)]
    pub settings: serde_json::Value,
    /// The tools the LLM can call (`@tools`), set for each call.
    #[serde(skip)]
    pub tools_guide: String,
    /// The call's conversation state, if it has one: the prompt tells the LLM
    /// where it stands, and the turn reads and changes it.
    #[serde(skip)]
    pub conversation: Option<std::sync::Arc<crate::conversation::Conversation>>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            system_instruction: String::new(),
            session_instruction: String::new(),
            working_set_max_turns: 24,
            head_compact_turns: 8,
            compose_budget_tokens: 3_000,
            recall_top_k: 3,
            summary_target_chars: 600,
            channel_capacity: 128,
            variables: Vec::new(),
            tts_guide: String::new(),
            settings: serde_json::Value::Null,
            tools_guide: String::new(),
            conversation: None,
        }
    }
}

impl ContextConfig {
    pub fn validate(&self) -> VesperResult<()> {
        let bad = |m: &str| Err(Fault::ConfigInvalid(format!("context: {m}")));
        if self.head_compact_turns == 0 || self.head_compact_turns > self.working_set_max_turns {
            return bad("head_compact_turns must be in 1..=working_set_max_turns");
        }
        for (i, v) in self.variables.iter().enumerate() {
            let n = &v.name;
            if !n.starts_with(|c: char| c.is_ascii_lowercase()) || !n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
                return bad(&format!("variable `{n}`: a name is lowercase letters, digits or _, starting with a letter"));
            }
            if crate::context::source::VARIABLES.iter().chain(crate::context::source::MODULES).any(|(built_in, _)| built_in == n) {
                return bad(&format!("variable `{n}`: that name is built in"));
            }
            if let Err(e) = v.check() {
                return bad(&e);
            }
            if self.variables[..i].iter().any(|o| &o.name == n) {
                return bad(&format!("two variables are named `{n}`"));
            }
        }
        if let Err(e) = crate::template::check(&self.system_instruction) {
            return bad(&format!("the system prompt: {e}"));
        }
        if self.compose_budget_tokens < 256 {
            return bad("compose_budget_tokens must be >= 256");
        }
        if self.channel_capacity == 0 || self.summary_target_chars == 0 {
            return bad("channel_capacity and summary_target_chars must be > 0");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_valid_and_broken_rejected() {
        ContextConfig::default().validate().unwrap();
        assert!(ContextConfig { head_compact_turns: 0, ..Default::default() }.validate().is_err());
        assert!(ContextConfig { channel_capacity: 0, ..Default::default() }.validate().is_err());
    }
}
