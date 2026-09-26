//! LLM (system 2) — streaming `POST /chat/completions`.
//!
//! Stateless: history and the system prompt arrive in every [`ChatPrompt`]
//! from the context engine, so a fallback provider continues seamlessly.

use async_trait::async_trait;
use futures::stream::StreamExt;
use serde::{Deserialize, Serialize};
use vesper::traits::{ChatPrompt, ThinkingEngine, TokenStream};

use crate::endpoint::{net, send, Endpoint, OPENAI_BASE_URL};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "gpt-4o-mini".into(), temperature: 0.7 }
    }
}

#[derive(Serialize)]
pub(crate) struct Msg<'a> {
    pub role: &'a str,
    pub content: &'a str,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Msg<'a>>,
    stream: bool,
    temperature: f32,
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
    client: reqwest::Client,
}

impl OpenAiLlm {
    pub fn new(cfg: &LlmConfig) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("LLM", &cfg.base_url, &cfg.api_key, &cfg.model)?,
            temperature: cfg.temperature,
            client: Endpoint::client()?,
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
        let body = ChatRequest { model: &self.endpoint.model, messages, stream: true, temperature: self.temperature };
        let resp = send("LLM", self.endpoint.post(&self.client, "chat/completions").json(&body)).await?;

        let mut lines = SseLines::default();
        let tokens = resp
            .bytes_stream()
            .map(move |chunk| match chunk {
                Ok(bytes) => Ok(lines.push(&bytes)),
                Err(e) => Err(net(e)),
            })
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
                Ok(chunk) => out.extend(
                    chunk.choices.into_iter().filter_map(|c| c.delta.content).filter(|c| !c.is_empty()),
                ),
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
