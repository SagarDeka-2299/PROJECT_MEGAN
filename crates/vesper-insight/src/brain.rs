//! The models insight thinks with. **System 1** is the small, fast model the
//! turn judge runs on: it rates every utterance's sentiment and emotion and
//! triages calls. **System 2** is the main LLM: it analyses a call, reflects
//! on it against the decision history, and consolidates the playbook. Both
//! are reached through [`Brain`], so this crate never knows a provider.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use vesper::traits::{ChatPrompt, ThinkingEngine};

/// One whole answer to one prompt.
#[async_trait]
pub trait Brain: Send + Sync {
    async fn ask(&self, system: &str, user: &str) -> anyhow::Result<String>;
    /// `provider:model`, recorded with what it produced.
    fn name(&self) -> String;
}

/// A [`ThinkingEngine`] as a [`Brain`]: the streamed tokens, joined.
pub struct EngineBrain {
    engine: Arc<dyn ThinkingEngine>,
    name: String,
}

impl EngineBrain {
    pub fn new(engine: Arc<dyn ThinkingEngine>, name: impl Into<String>) -> Self {
        Self { engine, name: name.into() }
    }
}

/// Longest answer read (a runaway model is cut here).
const MAX_ANSWER_CHARS: usize = 60_000;

#[async_trait]
impl Brain for EngineBrain {
    async fn ask(&self, system: &str, user: &str) -> anyhow::Result<String> {
        let mut stream = self.engine.generate(&ChatPrompt::single(system, user)).await?;
        let mut out = String::new();
        while let Some(token) = stream.next().await {
            out.push_str(&token?);
            if out.len() > MAX_ANSWER_CHARS {
                break;
            }
        }
        Ok(out)
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

/// The two systems a task may use. Either may be missing (no key, no model):
/// every step then falls back to what needs no model.
#[derive(Clone, Default)]
pub struct Brains {
    pub system1: Option<Arc<dyn Brain>>,
    pub system2: Option<Arc<dyn Brain>>,
}

impl Brains {
    /// System 1, else System 2 (a slower answer beats none).
    pub fn fast(&self) -> Option<&Arc<dyn Brain>> {
        self.system1.as_ref().or(self.system2.as_ref())
    }

    /// System 2, else System 1.
    pub fn deep(&self) -> Option<&Arc<dyn Brain>> {
        self.system2.as_ref().or(self.system1.as_ref())
    }
}

/// The first JSON value (object or array) in a model's answer: code fences,
/// a preamble or trailing chatter are skipped. `None` when there is none.
pub fn json_in(text: &str) -> Option<serde_json::Value> {
    let text = text.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        if v.is_object() || v.is_array() {
            return Some(v);
        }
    }
    // Try every `{` / `[` as a start, longest balanced candidate first.
    for (start, open) in text.char_indices().filter(|(_, c)| *c == '{' || *c == '[') {
        let close = if open == '{' { '}' } else { ']' };
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escaped = false;
        for (i, c) in text[start..].char_indices() {
            if in_str {
                match (escaped, c) {
                    (true, _) => escaped = false,
                    (false, '\\') => escaped = true,
                    (false, '"') => in_str = false,
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => in_str = true,
                c if c == open => depth += 1,
                c if c == close => {
                    depth -= 1;
                    if depth == 0 {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text[start..start + i + c.len_utf8()]) {
                            return Some(v);
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Ask `brain` and read the JSON in its answer; one retry with a reminder
/// when the first answer has none.
pub async fn ask_json(brain: &dyn Brain, system: &str, user: &str) -> anyhow::Result<serde_json::Value> {
    let first = brain.ask(system, user).await?;
    if let Some(v) = json_in(&first) {
        return Ok(v);
    }
    let again = format!("{user}\n\nAnswer with the JSON only: no prose, no code fences.");
    let second = brain.ask(system, &again).await?;
    json_in(&second).ok_or_else(|| anyhow::anyhow!("{} answered without JSON: {}", brain.name(), second.chars().take(200).collect::<String>()))
}

/// A canned brain for tests and previews: answers each call with the next
/// string (the last one repeats).
pub struct ScriptedBrain {
    answers: std::sync::Mutex<std::collections::VecDeque<String>>,
    last: std::sync::Mutex<String>,
    pub asked: std::sync::Mutex<Vec<(String, String)>>,
}

impl ScriptedBrain {
    pub fn new(answers: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { answers: std::sync::Mutex::new(answers.into_iter().map(Into::into).collect()), last: Default::default(), asked: Default::default() }
    }
}

#[async_trait]
impl Brain for ScriptedBrain {
    async fn ask(&self, system: &str, user: &str) -> anyhow::Result<String> {
        self.asked.lock().unwrap_or_else(|p| p.into_inner()).push((system.to_string(), user.to_string()));
        let next = self.answers.lock().unwrap_or_else(|p| p.into_inner()).pop_front();
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = next {
            *last = n;
        }
        Ok(last.clone())
    }

    fn name(&self) -> String {
        "scripted:test".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_found_in_chatty_answers() {
        assert_eq!(json_in(r#"{"a":1}"#), Some(serde_json::json!({ "a": 1 })));
        assert_eq!(json_in("Sure! ```json\n[1,2]\n```"), Some(serde_json::json!([1, 2])));
        assert_eq!(json_in(r#"Here: {"t":"a } brace","n":{"x":[1]}} done"#), Some(serde_json::json!({ "t": "a } brace", "n": { "x": [1] } })));
        assert_eq!(json_in("no json at all"), None);
        assert_eq!(json_in(r#"{broken} then {"ok":true}"#), Some(serde_json::json!({ "ok": true })));
    }

    #[tokio::test]
    async fn ask_json_retries_once() {
        let b = ScriptedBrain::new(["I think it is fine.", r#"{"ok":true}"#]);
        assert_eq!(ask_json(&b, "s", "u").await.unwrap(), serde_json::json!({ "ok": true }));
        assert_eq!(b.asked.lock().unwrap().len(), 2);
        let never = ScriptedBrain::new(["nope"]);
        assert!(ask_json(&never, "s", "u").await.is_err());
    }
}
