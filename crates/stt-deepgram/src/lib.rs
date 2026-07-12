//! Deepgram pre-recorded transcription adapter.
//!
//! Implements [`vesper::traits::SpeechDecoder`] by uploading one
//! complete utterance (f32 samples) as raw `linear16` PCM and parsing
//! the JSON response. Pre-recorded works well here because the pipeline
//! already hands ASR one finished utterance at a time after VAD/silence.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::traits::SpeechDecoder;

const DEFAULT_BASE_URL: &str = "https://api.deepgram.com";
const DEFAULT_MODEL: &str = "nova-3";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DeepgramSttBackendConfig {
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default = "default_smart_format")]
    pub smart_format: bool,
    #[serde(default)]
    pub punctuate: Option<bool>,
}

fn default_model() -> String { DEFAULT_MODEL.to_string() }
fn default_language() -> String { "en".to_string() }
fn default_sample_rate() -> u32 { 16_000 }
fn default_base_url() -> String { DEFAULT_BASE_URL.to_string() }
fn default_smart_format() -> bool { true }

impl Default for DeepgramSttBackendConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: default_model(),
            language: default_language(),
            sample_rate: default_sample_rate(),
            base_url: default_base_url(),
            smart_format: default_smart_format(),
            punctuate: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct DgResponse {
    #[serde(default)]
    results: Option<DgResults>,
}

#[derive(Debug, Deserialize)]
struct DgResults {
    #[serde(default)]
    channels: Vec<DgChannel>,
}

#[derive(Debug, Deserialize)]
struct DgChannel {
    #[serde(default)]
    alternatives: Vec<DgAlternative>,
}

#[derive(Debug, Deserialize)]
struct DgAlternative {
    #[serde(default)]
    transcript: String,
}

pub struct DeepgramStt {
    cfg: DeepgramSttBackendConfig,
    client: reqwest::Client,
}

impl DeepgramStt {
    pub fn new(cfg: &DeepgramSttBackendConfig) -> anyhow::Result<Self> {
        if cfg.api_key.trim().is_empty() {
            anyhow::bail!("Deepgram api_key is empty");
        }
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()?;
        Ok(Self { cfg: cfg.clone(), client })
    }
}

#[async_trait]
impl SpeechDecoder for DeepgramStt {
    async fn transcribe(&self, chunk: &[f32]) -> anyhow::Result<Option<String>> {
        if chunk.is_empty() {
            return Ok(None);
        }
        // Drop near-silence so we don't waste Deepgram credits on background noise.
        let rms = (chunk.iter().map(|&s| s * s).sum::<f32>() / chunk.len() as f32).sqrt();
        if rms < 0.005 {
            return Ok(None);
        }

        let mut pcm = Vec::with_capacity(chunk.len() * 2);
        for &s in chunk {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
        }

        let mut url = format!(
            "{}/v1/listen?encoding=linear16&sample_rate={}&channels=1&model={}&language={}",
            self.cfg.base_url.trim_end_matches('/'),
            self.cfg.sample_rate,
            self.cfg.model,
            self.cfg.language,
        );
        if self.cfg.smart_format {
            url.push_str("&smart_format=true");
        }
        if let Some(p) = self.cfg.punctuate {
            url.push_str(&format!("&punctuate={p}"));
        }

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Token {}", self.cfg.api_key))
            .header("Content-Type", "audio/raw")
            .body(pcm)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Deepgram STT HTTP {}: {}", status, text);
        }

        let parsed: DgResponse = resp.json().await?;
        let transcript = parsed
            .results
            .and_then(|r| r.channels.into_iter().next())
            .and_then(|c| c.alternatives.into_iter().next())
            .map(|a| a.transcript)
            .unwrap_or_default()
            .trim()
            .to_string();

        if transcript.is_empty() {
            Ok(None)
        } else {
            Ok(Some(transcript))
        }
    }
}
