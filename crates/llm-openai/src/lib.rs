//! Universal OpenAI-compatible LLM gateway (streaming).
//!
//! Implements [`vesper::traits::ThinkingEngine`] against any `/chat/completions`
//! endpoint with `stream: true`. One client serves **every** OpenAI-compatible
//! provider — OpenAI, Gemini (its `/v1beta/openai` endpoint), Groq, Together,
//! OpenRouter, DeepSeek, Mistral, and local servers (Ollama, vLLM, LM Studio) —
//! selected purely by config: `base_url`, `model`, and
//! `auth_header`/`auth_prefix`/`extra_headers`.
//!
//! The engine is **stateless**: history and the system prompt arrive in every
//! [`ChatPrompt`] from the core's context engine. Deadlines, retries and
//! failover live in the core too; this crate only classifies failures
//! (network / 408 / 429 / 5xx are [`transient`]).

use async_trait::async_trait;
use futures::stream::StreamExt;
use serde::{Deserialize, Serialize};
use vesper::error::{http_error, transient};
use vesper::traits::{ChatPrompt, ThinkingEngine, TokenStream};

pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenAiBackendConfig {
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    pub temperature: f32,
    /// Header carrying the credential (`x-api-key` for Anthropic-style providers).
    pub auth_header: String,
    /// Value prefix before the key (`""` for raw-key schemes).
    pub auth_prefix: String,
    /// Extra static headers (e.g. `anthropic-version`).
    pub extra_headers: Vec<(String, String)>,
}

impl Default for OpenAiBackendConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: "gpt-4o-mini".into(),
            base_url: OPENAI_BASE_URL.into(),
            temperature: 0.7,
            auth_header: "Authorization".into(),
            auth_prefix: "Bearer ".into(),
            extra_headers: Vec::new(),
        }
    }
}

impl OpenAiBackendConfig {
    /// Google Gemini through its OpenAI-compatible endpoint.
    pub fn gemini() -> Self {
        Self { model: "gemini-2.5-flash".into(), base_url: GEMINI_BASE_URL.into(), ..Self::default() }
    }
}

#[derive(Serialize)]
struct Msg<'a> {
    role: &'a str,
    content: &'a str,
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

pub struct OpenAiEngine {
    cfg: OpenAiBackendConfig,
    client: reqwest::Client,
}

impl OpenAiEngine {
    pub fn new(cfg: &OpenAiBackendConfig) -> anyhow::Result<Self> {
        anyhow::ensure!(!cfg.model.trim().is_empty(), "LLM model is empty");
        // No total timeout: a long reply may legitimately stream for a while.
        // The core bounds time-to-first-token and token stalls.
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()?;
        Ok(Self { cfg: cfg.clone(), client })
    }
}

/// Network failures (connect, timeout, reset) are transient; the URL is
/// stripped so a key-bearing query string can never reach a log.
fn net(e: reqwest::Error) -> anyhow::Error {
    transient(e.without_url())
}

#[async_trait]
impl ThinkingEngine for OpenAiEngine {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let url = format!("{}/chat/completions", self.cfg.base_url.trim_end_matches('/'));
        let mut messages = Vec::with_capacity(prompt.messages.len() + 1);
        if !prompt.system.is_empty() {
            messages.push(Msg { role: "system", content: &prompt.system });
        }
        messages.extend(prompt.messages.iter().map(|m| Msg { role: m.role.as_str(), content: &m.content }));
        let body = ChatRequest { model: &self.cfg.model, messages, stream: true, temperature: self.cfg.temperature };

        let mut req = self.client.post(&url);
        if !self.cfg.api_key.trim().is_empty() {
            req = req.header(self.cfg.auth_header.as_str(), format!("{}{}", self.cfg.auth_prefix, self.cfg.api_key));
        }
        for (k, v) in &self.cfg.extra_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.json(&body).send().await.map_err(net)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(http_error("LLM", status.as_u16(), &resp.text().await.unwrap_or_default()));
        }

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
