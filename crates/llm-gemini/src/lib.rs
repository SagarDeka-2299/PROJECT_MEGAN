//! Google Gemini streaming adapter.
//!
//! Uses `models/{model}:streamGenerateContent?alt=sse` so we get an SSE
//! response we can parse incrementally. The "Gemini 3.1 Pro" naming the user
//! mentioned isn't a public model ID — the field is configurable; default
//! is `gemini-2.5-pro`. Override via `[llm] model = "..."`.

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use vesper::traits::ThinkingEngine;
use tokio::sync::{mpsc, Mutex};
use tokio_stream::wrappers::ReceiverStream;

const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const DEFAULT_MODEL: &str = "gemini-2.5-pro";

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct GeminiBackendConfig {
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
}

fn default_model() -> String { DEFAULT_MODEL.to_string() }
fn default_base_url() -> String { DEFAULT_BASE_URL.to_string() }
fn default_temperature() -> f32 { 0.7 }
fn default_max_history() -> usize { 20 }
fn default_system_prompt() -> String {
    "You are VESPER, a real-time voice assistant. Keep replies short, conversational, \
     and natural for spoken delivery — one or two sentences unless the user asks for more."
        .to_string()
}

impl Default for GeminiBackendConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: default_model(),
            base_url: default_base_url(),
            system_prompt: default_system_prompt(),
            temperature: default_temperature(),
            max_history_turns: default_max_history(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct Part {
    text: String,
}

#[derive(Debug, Clone, Serialize)]
struct Content {
    role: String,
    parts: Vec<Part>,
}

#[derive(Debug, Serialize)]
struct GenConfig {
    temperature: f32,
}

#[derive(Debug, Serialize)]
struct SystemInstruction<'a> {
    parts: Vec<PartRef<'a>>,
}

#[derive(Debug, Serialize)]
struct PartRef<'a> {
    text: &'a str,
}

#[derive(Debug, Serialize)]
struct GenerateRequest<'a> {
    contents: &'a [Content],
    #[serde(rename = "systemInstruction")]
    system_instruction: SystemInstruction<'a>,
    #[serde(rename = "generationConfig")]
    generation_config: GenConfig,
}

#[derive(Debug, Deserialize)]
struct StreamResponse {
    #[serde(default)]
    candidates: Vec<Candidate>,
}

#[derive(Debug, Deserialize)]
struct Candidate {
    #[serde(default)]
    content: Option<RespContent>,
}

#[derive(Debug, Deserialize)]
struct RespContent {
    #[serde(default)]
    parts: Vec<RespPart>,
}

#[derive(Debug, Deserialize)]
struct RespPart {
    #[serde(default)]
    text: Option<String>,
}

pub struct GeminiEngine {
    cfg: GeminiBackendConfig,
    client: reqwest::Client,
    history: Arc<Mutex<Vec<Content>>>,
}

impl GeminiEngine {
    pub fn new(cfg: &GeminiBackendConfig) -> anyhow::Result<Self> {
        if cfg.api_key.trim().is_empty() {
            anyhow::bail!("Gemini api_key is empty");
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

    pub async fn reset(&self) {
        self.history.lock().await.clear();
    }
}

#[async_trait]
impl ThinkingEngine for GeminiEngine {
    async fn generate<'a>(
        &'a self,
        query: &'a str,
    ) -> anyhow::Result<BoxStream<'static, String>> {
        let url = format!(
            "{}/models/{}:streamGenerateContent?alt=sse&key={}",
            self.cfg.base_url.trim_end_matches('/'),
            self.cfg.model,
            self.cfg.api_key,
        );

        let contents: Vec<Content> = {
            let mut hist = self.history.lock().await;
            hist.push(Content {
                role: "user".into(),
                parts: vec![Part { text: query.to_string() }],
            });
            let max_msgs = self.cfg.max_history_turns.saturating_mul(2);
            if max_msgs > 0 && hist.len() > max_msgs {
                let drop_n = hist.len() - max_msgs;
                hist.drain(0..drop_n);
            }
            hist.clone()
        };

        let body = GenerateRequest {
            contents: &contents,
            system_instruction: SystemInstruction {
                parts: vec![PartRef { text: &self.cfg.system_prompt }],
            },
            generation_config: GenConfig { temperature: self.cfg.temperature },
        };

        let resp = self.client.post(&url).json(&body).send().await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Gemini HTTP {}: {}", status, text);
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
                        if data.is_empty() { continue; }
                        let Ok(parsed) = serde_json::from_str::<StreamResponse>(data) else { continue };
                        for cand in parsed.candidates {
                            let Some(content) = cand.content else { continue };
                            for p in content.parts {
                                if let Some(t) = p.text {
                                    if !t.is_empty() {
                                        assistant_acc.push_str(&t);
                                        if tx.send(t).await.is_err() {
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !assistant_acc.is_empty() {
                let mut hist = history.lock().await;
                hist.push(Content {
                    role: "model".into(),
                    parts: vec![Part { text: assistant_acc }],
                });
            }
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }
}
