//! LLM (system 2) — streaming `POST /chat/completions`.
//!
//! Stateless: history and the system prompt arrive in every [`ChatPrompt`]
//! from the context engine, so a fallback provider continues seamlessly.

use async_trait::async_trait;
use futures::stream::StreamExt;
use serde::{Deserialize, Serialize};
use vesper::traits::{ChatPrompt, ThinkingEngine, TokenStream};

use crate::endpoint::{Endpoint, OPENAI_BASE_URL};
use vesper::trace::Task;
use vesper_http::Http;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    /// Provider-specific fields merged into every request body.
    pub extra: Extra,
}

/// Extra JSON fields for a request body, e.g. OpenRouter's
/// `{"reasoning": {"enabled": false}}` so a thinking model answers at once.
pub type Extra = serde_json::Map<String, serde_json::Value>;

impl Default for LlmConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "gpt-4o-mini".into(), temperature: 0.7, extra: Extra::new() }
    }
}

#[derive(Serialize)]
pub(crate) struct Msg<'a> {
    pub role: &'a str,
    pub content: &'a str,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Msg<'a>>,
    stream: bool,
    stream_options: StreamOptions,
    temperature: f32,
    /// OpenRouter's sticky-routing key: every request of a call reaches the
    /// same provider, so its prompt cache (warmed ahead) is reused.
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(flatten)]
    extra: &'a Extra,
}

/// A warm-up: the same request, cut to one token and not streamed.
#[derive(Serialize)]
struct WarmRequest<'a> {
    model: &'a str,
    messages: Vec<Msg<'a>>,
    stream: bool,
    max_tokens: u32,
    temperature: f32,
    /// OpenRouter's sticky-routing key: every request of a call reaches the
    /// same provider, so its prompt cache (warmed ahead) is reused.
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(flatten)]
    extra: &'a Extra,
}

#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Delta,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
}

pub struct OpenAiLlm {
    endpoint: Endpoint,
    temperature: f32,
    extra: Extra,
    /// One per call, sent to OpenRouter only (other APIs may reject the field).
    session_id: Option<String>,
}

impl OpenAiLlm {
    pub fn new(cfg: &LlmConfig, http: Http) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("LLM", &cfg.base_url, &cfg.api_key, &cfg.model, http)?,
            temperature: cfg.temperature,
            extra: cfg.extra.clone(),
            session_id: cfg.base_url.contains("openrouter.ai").then(|| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                format!("vesper-{:x}-{:x}", now.as_millis(), now.subsec_nanos() ^ std::process::id())
            }),
        })
    }
}

#[async_trait]
impl ThinkingEngine for OpenAiLlm {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let messages = messages(prompt);
        let body = ChatRequest { model: &self.endpoint.model, messages, stream: true, stream_options: StreamOptions { include_usage: true }, temperature: self.temperature, session_id: self.session_id.as_deref(), extra: &self.extra };
        // Ask for the usage in the final chunk (the transport records it).
        let chunks = self.endpoint.call(Task::Llm, "LLM", "chat/completions").json(&body)?.stream().await?;
        let mut lines = SseLines::default();
        let tokens = chunks
            .map(move |chunk| chunk.map(|bytes| lines.push(&bytes)))
            .flat_map(|r| match r {
                Ok(toks) => futures::stream::iter(toks.into_iter().map(Ok).collect::<Vec<_>>()),
                Err(e) => futures::stream::iter(vec![Err(e)]),
            });
        Ok(Box::pin(tokens))
    }

    /// Providers with automatic prefix caching (OpenAI, DeepSeek, … — via
    /// OpenRouter, which routes the next request to the same provider) keep
    /// this prompt's prefix for the real request.
    async fn warm(&self, prompt: &ChatPrompt) -> anyhow::Result<()> {
        let body = WarmRequest { model: &self.endpoint.model, messages: messages(prompt), stream: false, max_tokens: 1, temperature: self.temperature, session_id: self.session_id.as_deref(), extra: &self.extra };
        self.endpoint.call(Task::Warm, "LLM warm-up", "chat/completions").json(&body)?.send().await?;
        Ok(())
    }
}

/// `prompt` as chat messages: the system block first, then the turns.
fn messages(prompt: &ChatPrompt) -> Vec<Msg<'_>> {
    let mut out = Vec::with_capacity(prompt.messages.len() + 1);
    if !prompt.system.is_empty() {
        out.push(Msg { role: "system", content: &prompt.system });
    }
    out.extend(prompt.messages.iter().map(|m| Msg { role: m.role.as_str(), content: &m.content }));
    out
}

/// Incremental SSE `data:` parser. Buffers raw bytes and only decodes complete
/// lines, so a multi-byte character split across network chunks is never lost;
/// accepts both `\n` and `\r\n` line endings.
#[derive(Default)]
struct SseLines {
    buf: Vec<u8>,
}

impl SseLines {
    /// Feed bytes; returns the content deltas completed by them.
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(nl) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&self.buf[start..start + nl]);
            start += nl + 1;
            let Some(data) = line.trim_end_matches('\r').strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            match serde_json::from_str::<StreamChunk>(data) {
                Ok(chunk) => out.extend(chunk.choices.into_iter().filter_map(|c| c.delta.content).filter(|c| !c.is_empty())),
                Err(e) => tracing::debug!(target: "llm_openai", "skipping unparsable SSE line: {e}"),
            }
        }
        self.buf.drain(..start);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::SseLines;

    #[test]
    fn split_multibyte_and_crlf_are_handled() {
        let event = "data: {\"choices\":[{\"delta\":{\"content\":\"नमस्ते 👋\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        let bytes = event.as_bytes();
        let mut p = SseLines::default();
        let mut got = Vec::new();
        // Feed one byte at a time — every UTF-8 sequence gets split.
        for b in bytes {
            got.extend(p.push(std::slice::from_ref(b)));
        }
        assert_eq!(got, vec!["नमस्ते 👋".to_string()]);
    }
}
