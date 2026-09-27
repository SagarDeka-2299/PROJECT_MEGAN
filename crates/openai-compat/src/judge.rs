//! System 1 — a small, fast model over `POST /chat/completions` answering in
//! JSON. Two jobs: the **turn judge** (is the user done, and if not, which
//! backchannel from a fixed list fits) and the **answer check** (may a cached
//! answer be spoken as it is, or should it only inform the LLM?).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::error::transient;
use vesper::traits::{AnswerCheck, ChatPrompt, TurnJudge, TurnVerdict};

use crate::endpoint::{send, transcript, Endpoint, OPENAI_BASE_URL};
use crate::llm::Msg;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct JudgeConfig {
    pub base_url: String,
    pub api_key: String,
    /// Pick a small, low-latency model: this runs on every pause.
    pub model: String,
    /// Backchannels the judge may pick while the user is mid-turn (empty = none).
    pub fillers: Vec<String>,
}

/// Default backchannels.
pub fn default_fillers() -> Vec<String> {
    ["Mm-hmm.", "Go on.", "I'm listening."].map(String::from).to_vec()
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "gpt-4o-mini".into(), fillers: default_fillers() }
    }
}

// Tuned against gpt-4o-mini: a softer "is the user likely to continue?"
// framing made it answer `false` for everything, so the bias is towards
// answering unless the words are clearly cut off.
const INSTRUCTIONS: &str = "You decide, for a voice assistant, whether the user has finished speaking. \
You get the conversation so far and the user's words up to a pause; they were transcribed in pieces, so stray \
punctuation inside them means nothing. Judge only how the words END.\n\
complete = true when they end in a complete question, request, command or reply that the assistant should \
answer now, however short (\"Hi.\", \"Yes.\", \"What's the time?\").\n\
complete = false only when they are clearly cut off: they end mid-clause or on a word like \"and\", \"but\", \
\"to\", \"the\", \"because\", \"um\", \"so\", or announce more to come (\"I have two questions.\").\n\
When unsure, choose true.\n\
Reply with JSON only: {\"complete\": true|false, \"filler\": string|null}.";

pub struct OpenAiJudge {
    endpoint: Endpoint,
    instructions: String,
    fillers: Vec<String>,
    client: reqwest::Client,
}

impl OpenAiJudge {
    pub fn new(cfg: &JudgeConfig) -> anyhow::Result<Self> {
        let fillers: Vec<String> = cfg.fillers.iter().map(|f| f.trim().to_string()).filter(|f| !f.is_empty()).collect();
        let rule = if fillers.is_empty() {
            " filler is always null.".to_string()
        } else {
            let list = fillers.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>().join(", ");
            format!(" filler is null when complete is true; when complete is false it is the one of [{list}] that fits best, or null.")
        };
        let endpoint = Endpoint::new("turn judge", &cfg.base_url, &cfg.api_key, &cfg.model)?;
        Ok(Self { endpoint, instructions: format!("{INSTRUCTIONS}{rule}"), fillers, client: Endpoint::client()? })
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

const CHECK_INSTRUCTIONS: &str = "You check a prepared answer for a voice assistant. An answer was prepared \
earlier for a question similar to what the user just asked. Decide whether it answers exactly what the user \
asked now and is still right in this conversation — not a different question, detail, time, place or person. \
Reply with JSON only: {\"use\": true|false}.";

impl OpenAiJudge {
    /// One small, deterministic chat call; the reply's text.
    async fn ask(&self, task: &str, system: &str, user: &str) -> anyhow::Result<String> {
        let body = Request {
            model: &self.endpoint.model,
            messages: [Msg { role: "system", content: system }, Msg { role: "user", content: user }],
            temperature: 0.0,
            max_tokens: 60,
        };
        let resp = send(task, self.endpoint.post(&self.client, "chat/completions").json(&body)).await?;
        let resp: Response = resp.json().await.map_err(|e| transient(e.without_url()))?;
        Ok(resp.choices.into_iter().next().and_then(|c| c.message.content).unwrap_or_default())
    }
}

fn conversation(history: &ChatPrompt) -> String {
    let convo = transcript(history);
    if convo.is_empty() { "(none)".into() } else { convo }
}

#[async_trait]
impl TurnJudge for OpenAiJudge {
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        let ask = format!("Conversation so far:\n{}\n\nThe user's words up to the pause: \"{user_said}\"", conversation(history));
        parse(&self.ask("turn judge", &self.instructions, &ask).await?, &self.fillers)
    }

    fn fillers(&self) -> Vec<String> {
        self.fillers.clone()
    }
}

/// System 1's other call: may a cached answer be spoken as it is?
#[async_trait]
impl AnswerCheck for OpenAiJudge {
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool> {
        let ask = format!(
            "Conversation so far:\n{}\n\nThe user asked: \"{user_said}\"\nPrepared for: \"{question}\"\nPrepared answer: \"{answer}\"",
            conversation(history)
        );
        let text = self.ask("answer check", CHECK_INSTRUCTIONS, &ask).await?;
        let json = json_object(&text).ok_or_else(|| anyhow::anyhow!("answer check returned no JSON: {text:?}"))?;
        #[derive(Deserialize)]
        struct Use {
            #[serde(rename = "use")]
            ok: bool,
        }
        Ok(serde_json::from_str::<Use>(json).map_err(|e| anyhow::anyhow!("answer check returned bad JSON ({e}): {json}"))?.ok)
    }
}

/// The outermost `{…}` of a model reply (prose or code fences around it are fine).
fn json_object(text: &str) -> Option<&str> {
    match (text.find('{'), text.rfind('}')) {
        (Some(s), Some(e)) if s < e => Some(&text[s..=e]),
        _ => None,
    }
}

/// Read the JSON verdict, tolerating prose or code fences around it. A filler
/// is kept only for an incomplete turn and only if it is one of `allowed`
/// (returned in its listed spelling, so it matches the pre-voiced audio).
fn parse(text: &str, allowed: &[String]) -> anyhow::Result<TurnVerdict> {
    let Some(json) = json_object(text) else { anyhow::bail!("turn judge returned no JSON: {text:?}") };
    let r: Ruling = serde_json::from_str(json).map_err(|e| anyhow::anyhow!("turn judge returned bad JSON ({e}): {json}"))?;
    let filler = r
        .filler
        .filter(|_| !r.complete)
        .and_then(|f| allowed.iter().find(|a| a.eq_ignore_ascii_case(f.trim())).cloned());
    Ok(TurnVerdict { complete: r.complete, filler })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_fenced_json_and_keeps_only_listed_fillers_for_incomplete_turns() {
        let allowed = ["Mm-hmm.".to_string(), "Go on.".to_string()];
        let v = parse("```json\n{\"complete\": false, \"filler\": \"go on.\"}\n```", &allowed).unwrap();
        assert!(!v.complete && v.filler.as_deref() == Some("Go on."));
        let v = parse("{\"complete\": true, \"filler\": \"Go on.\"}", &allowed).unwrap();
        assert!(v.complete && v.filler.is_none(), "no filler once the turn is over");
        let v = parse("{\"complete\": false, \"filler\": \"Tell me more!\"}", &allowed).unwrap();
        assert!(v.filler.is_none(), "unlisted phrase has no voiced audio");
        assert!(parse("I think they are done", &allowed).is_err());
    }
}
