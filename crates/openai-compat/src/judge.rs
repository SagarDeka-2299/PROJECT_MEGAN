//! Turn judge (system 1) — a small, fast model over `POST /chat/completions`
//! answering in JSON: is the user done, and what can be said right away?

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::error::transient;
use vesper::traits::{ChatPrompt, TurnJudge, TurnVerdict};

use crate::endpoint::{send, transcript, Endpoint, OPENAI_BASE_URL};
use crate::llm::Msg;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct JudgeConfig {
    pub base_url: String,
    pub api_key: String,
    /// Pick a small, low-latency model: this runs on every pause.
    pub model: String,
    /// Ask for a filler phrase to speak while the main LLM thinks.
    pub fillers: bool,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "gpt-4o-mini".into(), fillers: true }
    }
}

const INSTRUCTIONS: &str = "You judge turn-taking for a voice assistant. The user is speaking and has just paused. \
Decide whether they have FINISHED their turn (a complete question, request or statement that expects a reply) \
or are likely to continue (trailing conjunction, unfinished clause, mid-list, thinking aloud). \
Reply with JSON only: {\"complete\": true|false, \"filler\": string|null}.";

const FILLER_RULE: &str = " When complete is true, filler is a 1-4 word natural acknowledgement the assistant can say \
immediately before its real answer (e.g. \"Sure.\", \"Good question.\", \"Let me check.\"), or null if none fits. \
Never answer the question in the filler.";

pub struct OpenAiJudge {
    endpoint: Endpoint,
    instructions: String,
    client: reqwest::Client,
}

impl OpenAiJudge {
    pub fn new(cfg: &JudgeConfig) -> anyhow::Result<Self> {
        let instructions = if cfg.fillers { format!("{INSTRUCTIONS}{FILLER_RULE}") } else { format!("{INSTRUCTIONS} Always use null for filler.") };
        Ok(Self { endpoint: Endpoint::new("turn judge", &cfg.base_url, &cfg.api_key, &cfg.model)?, instructions, client: Endpoint::client()? })
    }
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    messages: [Msg<'a>; 2],
    temperature: f32,
    max_tokens: u32,
}

#[derive(Deserialize)]
struct Response {
    choices: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    message: Content,
}
#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct Ruling {
    complete: bool,
    #[serde(default)]
    filler: Option<String>,
}

#[async_trait]
impl TurnJudge for OpenAiJudge {
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        let convo = transcript(history);
        let ask = format!(
            "Conversation so far:\n{}\n\nThe user is saying (possibly unfinished): \"{user_said}\"",
            if convo.is_empty() { "(none)" } else { convo.as_str() }
        );
        let body = Request {
            model: &self.endpoint.model,
            messages: [Msg { role: "system", content: &self.instructions }, Msg { role: "user", content: &ask }],
            temperature: 0.0,
            max_tokens: 60,
        };
        let resp = send("turn judge", self.endpoint.post(&self.client, "chat/completions").json(&body)).await?;
        let resp: Response = resp.json().await.map_err(|e| transient(e.without_url()))?;
        let text = resp.choices.into_iter().next().and_then(|c| c.message.content).unwrap_or_default();
        parse(&text)
    }
}

/// Read the JSON verdict, tolerating prose or code fences around it.
fn parse(text: &str) -> anyhow::Result<TurnVerdict> {
    let (start, end) = (text.find('{'), text.rfind('}'));
    let json = match (start, end) {
        (Some(s), Some(e)) if s < e => &text[s..=e],
        _ => anyhow::bail!("turn judge returned no JSON: {text:?}"),
    };
    let r: Ruling = serde_json::from_str(json).map_err(|e| anyhow::anyhow!("turn judge returned bad JSON ({e}): {json}"))?;
    let filler = r.filler.map(|f| f.trim().to_string()).filter(|f| !f.is_empty() && r.complete);
    Ok(TurnVerdict { complete: r.complete, filler })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_fenced_json_and_drops_fillers_for_incomplete_turns() {
        let v = parse("```json\n{\"complete\": true, \"filler\": \"Sure.\"}\n```").unwrap();
        assert!(v.complete && v.filler.as_deref() == Some("Sure."));
        let v = parse("{\"complete\": false, \"filler\": \"Hmm\"}").unwrap();
        assert!(!v.complete && v.filler.is_none());
        assert!(parse("I think they are done").is_err());
    }
}
