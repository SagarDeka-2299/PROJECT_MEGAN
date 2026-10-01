//! STT — `POST /audio/transcriptions` (multipart WAV upload, one utterance).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::audio::{rms, wav};
use vesper::error::transient;
use vesper::traits::SpeechDecoder;

use crate::endpoint::{Endpoint, OPENAI_BASE_URL};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SttConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// ISO-639-1 hint; empty = let the provider detect it.
    pub language: String,
}

impl Default for SttConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "whisper-1".into(), language: "en".into() }
    }
}

pub struct OpenAiStt {
    endpoint: Endpoint,
    language: String,
    sample_rate: u32,
}

impl OpenAiStt {
    /// `sample_rate` is the rate of the audio the pipeline hands over.
    pub fn new(cfg: &SttConfig, sample_rate: u32, http: vesper_http::Http) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("STT", &cfg.base_url, &cfg.api_key, &cfg.model, http)?,
            language: cfg.language.trim().to_string(),
            sample_rate,
        })
    }
}

#[derive(Deserialize)]
struct Transcription {
    text: String,
}

#[async_trait]
impl SpeechDecoder for OpenAiStt {
    async fn transcribe(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        // Don't pay for (or hallucinate on) near-silence.
        if rms(pcm) < 0.005 {
            return Ok(None);
        }
        let mut fields = vec![("model", self.endpoint.model.clone()), ("response_format", "json".to_string())];
        if !self.language.is_empty() {
            fields.push(("language", self.language.clone()));
        }
        let file = ("speech.wav", wav(pcm, self.sample_rate), "audio/wav");
        let raw = self
            .endpoint
            .call(vesper::trace::Task::Stt, "STT", "audio/transcriptions")
            .multipart_audio(&fields, file, &vesper::audio::f32_to_i16_bytes(pcm), self.sample_rate)?
            .send()
            .await?;
        let body: Transcription = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("STT: bad response: {e}")))?;
        let text = body.text.trim();
        Ok((!text.is_empty()).then(|| text.to_string()))
    }
}
