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
}

impl OpenAiLlm {
    pub fn new(cfg: &LlmConfig, http: Http) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("LLM", &cfg.base_url, &cfg.api_key, &cfg.model, http)?,
            temperature: cfg.temperature,
            extra: cfg.extra.clone(),
        })
    }
}

#[async_trait]
impl ThinkingEngine for OpenAiLlm {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let mut messages = Vec::with_capacity(prompt.messages.len() + 1);
        if !prompt.system.is_empty() {
            messages.push(Msg { role: "system", content: &prompt.system });
        }
        messages.extend(prompt.messages.iter().map(|m| Msg { role: m.role.as_str(), content: &m.content }));
        let body = ChatRequest { model: &self.endpoint.model, messages, stream: true, stream_options: StreamOptions { include_usage: true }, temperature: self.temperature, extra: &self.extra };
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
