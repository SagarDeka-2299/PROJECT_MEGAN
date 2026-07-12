//! Deepgram Aura TTS adapter — non-streaming `/v1/speak` REST call.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::traits::SpeechSynth;



const DEFAULT_BASE_URL: &str = "https://api.deepgram.com";
const DEFAULT_MODEL: &str = "aura-asteria-en";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DeepgramTtsBackendConfig {
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    /// 16000 / 22050 / 24000 / 32000 / 48000 are supported with linear16.
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_base_url")]
    pub base_url: String,
}

fn default_model() -> String { DEFAULT_MODEL.to_string() }
fn default_sample_rate() -> u32 { 16_000 }
fn default_base_url() -> String { DEFAULT_BASE_URL.to_string() }

impl Default for DeepgramTtsBackendConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: default_model(),
            sample_rate: default_sample_rate(),
            base_url: default_base_url(),
        }
    }
}

#[derive(Debug, Serialize)]
struct SpeakRequest<'a> {
    text: &'a str,
}

pub struct DeepgramTts {
    cfg: DeepgramTtsBackendConfig,
    client: reqwest::Client,
}

impl DeepgramTts {
    pub fn new(cfg: &DeepgramTtsBackendConfig) -> anyhow::Result<Self> {
        if cfg.api_key.trim().is_empty() {
            anyhow::bail!("Deepgram api_key is empty");
        }
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()?;
        Ok(Self { cfg: cfg.clone(), client })
    }

    pub fn sample_rate(&self) -> u32 { self.cfg.sample_rate }
}

#[async_trait]
impl SpeechSynth for DeepgramTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(vec![]);
        }

        let url = format!(
            "{}/v1/speak?model={}&encoding=linear16&container=none&sample_rate={}",
            self.cfg.base_url.trim_end_matches('/'),
            self.cfg.model,
            self.cfg.sample_rate,
        );

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Token {}", self.cfg.api_key))
            .header("Content-Type", "application/json")
            .json(&SpeakRequest { text })
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Deepgram TTS HTTP {}: {}", status, body);
        }

        let bytes = resp.bytes().await?;
        let samples: Vec<f32> = bytes
            .chunks_exact(2)
            .map(|b| {
                let v = i16::from_le_bytes([b[0], b[1]]);
                v as f32 / 32768.0
            })
            .collect();

        Ok(samples)
    }
}
