//! TTS — `POST /audio/speech` with `response_format = "pcm"` (raw 16-bit mono).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::audio::i16_bytes_to_f32;
use vesper::error::transient;
use vesper::traits::SpeechSynth;

use crate::endpoint::{send, Endpoint, OPENAI_BASE_URL};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub speed: f32,
    /// Rate of the PCM the server returns (OpenAI: 24000).
    pub sample_rate: u32,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            base_url: OPENAI_BASE_URL.into(),
            api_key: String::new(),
            model: "gpt-4o-mini-tts".into(),
            voice: "alloy".into(),
            speed: 1.0,
            sample_rate: 24_000,
        }
    }
}

pub struct OpenAiTts {
    endpoint: Endpoint,
    voice: String,
    speed: f32,
    sample_rate: u32,
    client: reqwest::Client,
}

impl OpenAiTts {
    pub fn new(cfg: &TtsConfig) -> anyhow::Result<Self> {
        anyhow::ensure!(!cfg.voice.trim().is_empty(), "TTS: voice is empty");
        anyhow::ensure!(cfg.sample_rate >= 8_000, "TTS: sample_rate must be >= 8000");
        Ok(Self {
            endpoint: Endpoint::new("TTS", &cfg.base_url, &cfg.api_key, &cfg.model)?,
            voice: cfg.voice.clone(),
            speed: cfg.speed,
            sample_rate: cfg.sample_rate,
            client: Endpoint::client()?,
        })
    }
}

#[derive(Serialize)]
struct SpeechRequest<'a> {
    model: &'a str,
    input: &'a str,
    voice: &'a str,
    response_format: &'static str,
    speed: f32,
}

#[async_trait]
impl SpeechSynth for OpenAiTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let body = SpeechRequest { model: &self.endpoint.model, input: text, voice: &self.voice, response_format: "pcm", speed: self.speed };
        let resp = send("TTS", self.endpoint.post(&self.client, "audio/speech").json(&body)).await?;
        let bytes = resp.bytes().await.map_err(|e| transient(e.without_url()))?;
        Ok(i16_bytes_to_f32(&bytes))
    }

    fn sample_rate_hz(&self) -> u32 {
        self.sample_rate
    }
}
