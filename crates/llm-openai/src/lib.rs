//! Universal OpenAI-compatible LLM gateway (streaming).
//!
//! Implements [`vesper::traits::ThinkingEngine`] against any `/chat/completions`
//! endpoint with `stream: true`. One client serves **every** OpenAI-compatible
//! provider — OpenAI, Groq, Together, OpenRouter, DeepSeek, Mistral, and local
//! servers (Ollama, vLLM, LM Studio) — selected purely by config: `base_url`,
//! `model`, and `auth_header`/`auth_prefix`/`extra_headers` (so `x-api-key`-style
//! providers like Anthropic work too). No per-provider struct or recompile.

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use vesper::traits::ThinkingEngine;
use tokio::sync::{mpsc, Mutex};
use tokio_stream::wrappers::ReceiverStream;

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const DEFAULT_MODEL: &str = "gpt-4o-mini";

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct OpenAiBackendConfig {
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default = "default_system_prompt")]
    pub system_prompt: String,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default = "default_max_history")]
    pub max_history_turns: usize,

    // ── Universal-gateway auth knobs (config-only; no per-provider struct) ──
    /// Header carrying the credential. Default `Authorization` (OpenAI/Groq/…);
    /// set `x-api-key` for Anthropic-style providers, etc.
    #[serde(default = "default_auth_header")]
    pub auth_header: String,
    /// Value prefix before the key. Default `"Bearer "`; set `""` for raw-key
    /// header schemes.
    #[serde(default = "default_auth_prefix")]
    pub auth_prefix: String,
    /// Extra static headers (e.g. `anthropic-version`), as name/value pairs.
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
}

fn default_model() -> String { DEFAULT_MODEL.to_string() }
fn default_base_url() -> String { DEFAULT_BASE_URL.to_string() }
fn default_temperature() -> f32 { 0.7 }
fn default_max_history() -> usize { 20 }
fn default_auth_header() -> String { "Authorization".to_string() }
fn default_auth_prefix() -> String { "Bearer ".to_string() }
fn default_system_prompt() -> String {
    "You are VESPER, a real-time voice assistant. Keep replies short, conversational, \
     and natural for spoken delivery — one or two sentences unless the user asks for more."
        .to_string()
}

impl Default for OpenAiBackendConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: default_model(),
            base_url: default_base_url(),
            system_prompt: default_system_prompt(),
            temperature: default_temperature(),
            max_history_turns: default_max_history(),
            auth_header: default_auth_header(),
            auth_prefix: default_auth_prefix(),
            extra_headers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Debug, Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [ChatMessage],
    stream: bool,
    temperature: f32,
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    choices: Vec<StreamChoice>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Delta,
}

#[derive(Debug, Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
}

pub struct OpenAiEngine {
    cfg: OpenAiBackendConfig,
    client: reqwest::Client,
    history: Arc<Mutex<Vec<ChatMessage>>>,
}

impl OpenAiEngine {
    pub fn new(cfg: &OpenAiBackendConfig) -> anyhow::Result<Self> {
        if cfg.api_key.trim().is_empty() {
            anyhow::bail!("OpenAI api_key is empty");
        }
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self {
            cfg: cfg.clone(),
            client,
            history: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// Drop all conversation history. Called on `End call`.
    pub async fn reset(&self) {
        self.history.lock().await.clear();
    }
}

#[async_trait]
impl ThinkingEngine for OpenAiEngine {
    async fn generate<'a>(
        &'a self,
        query: &'a str,
    ) -> anyhow::Result<BoxStream<'static, String>> {
        let url = format!("{}/chat/completions", self.cfg.base_url.trim_end_matches('/'));

        let mut messages: Vec<ChatMessage> = Vec::new();
        messages.push(ChatMessage {
            role: "system".into(),
            content: self.cfg.system_prompt.clone(),
        });
        {
            let mut hist = self.history.lock().await;
            hist.push(ChatMessage { role: "user".into(), content: query.to_string() });
            let max_msgs = self.cfg.max_history_turns.saturating_mul(2);
            if max_msgs > 0 && hist.len() > max_msgs {
                let drop_n = hist.len() - max_msgs;
                hist.drain(0..drop_n);
            }
            messages.extend(hist.iter().cloned());
        }

        let body = ChatRequest {
            model: &self.cfg.model,
            messages: &messages,
            stream: true,
            temperature: self.cfg.temperature,
        };

        // Configurable auth: default `Authorization: Bearer <key>`, but any
        // header/prefix works (e.g. `x-api-key: <key>`), plus static extras.
        let mut req = self.client.post(&url);
        if !self.cfg.api_key.trim().is_empty() {
            req = req.header(
                self.cfg.auth_header.as_str(),
                format!("{}{}", self.cfg.auth_prefix, self.cfg.api_key),
            );
        }
        for (k, v) in &self.cfg.extra_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.json(&body).send().await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("OpenAI HTTP {}: {}", status, text);
        }

        let (tx, rx) = mpsc::channel::<String>(64);
        let history = self.history.clone();
        let mut byte_stream = resp.bytes_stream();

        tokio::spawn(async move {
            let mut buf = String::new();
            let mut assistant_acc = String::new();
            while let Some(chunk) = byte_stream.next().await {
                let Ok(chunk) = chunk else { break };
                let Ok(s) = std::str::from_utf8(&chunk) else { continue };
                buf.push_str(s);

                while let Some(idx) = buf.find("\n\n") {
                    let event = buf[..idx].to_string();
                    buf.drain(..idx + 2);
                    for line in event.lines() {
                        let line = line.trim();
                        let Some(data) = line.strip_prefix("data:") else { continue };
                        let data = data.trim();
                        if data == "[DONE]" { continue; }
                        let Ok(parsed) = serde_json::from_str::<StreamChunk>(data) else { continue };
                        for choice in parsed.choices {
                            if let Some(c) = choice.delta.content {
                                if !c.is_empty() {
                                    assistant_acc.push_str(&c);
                                    if tx.send(c).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !assistant_acc.is_empty() {
                let mut hist = history.lock().await;
                hist.push(ChatMessage { role: "assistant".into(), content: assistant_acc });
            }
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }
}
