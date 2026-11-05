//! # `context::config` — context engine configuration

use crate::error::{Fault, VesperResult};

/// A value the user named, to reuse in the system prompt as `@name`.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptVariable {
    pub name: String,
    pub value: String,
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
    /// How to write for the voice in use (`@tts_guide`), set for each call.
    #[serde(skip)]
    pub tts_guide: String,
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
            if crate::context::source::VARIABLES.iter().any(|(built_in, _)| built_in == n) {
                return bad(&format!("variable `{n}`: that name is built in"));
            }
            if self.variables[..i].iter().any(|o| &o.name == n) {
                return bad(&format!("two variables are named `{n}`"));
            }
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
