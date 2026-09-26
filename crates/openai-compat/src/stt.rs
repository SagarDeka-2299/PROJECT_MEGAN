//! STT — `POST /audio/transcriptions` (multipart WAV upload, one utterance).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::audio::{f32_to_i16_bytes, rms};
use vesper::error::transient;
use vesper::traits::SpeechDecoder;

use crate::endpoint::{send, Endpoint, OPENAI_BASE_URL};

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
    client: reqwest::Client,
}

impl OpenAiStt {
    /// `sample_rate` is the rate of the audio the pipeline hands over.
    pub fn new(cfg: &SttConfig, sample_rate: u32) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("STT", &cfg.base_url, &cfg.api_key, &cfg.model)?,
            language: cfg.language.trim().to_string(),
            sample_rate,
            client: Endpoint::client()?,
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
        let file = reqwest::multipart::Part::bytes(wav(pcm, self.sample_rate)).file_name("speech.wav").mime_str("audio/wav")?;
        let mut form = reqwest::multipart::Form::new()
            .part("file", file)
            .text("model", self.endpoint.model.clone())
            .text("response_format", "json");
        if !self.language.is_empty() {
            form = form.text("language", self.language.clone());
        }
        let resp = send("STT", self.endpoint.post(&self.client, "audio/transcriptions").multipart(form)).await?;
        let body: Transcription = resp.json().await.map_err(|e| transient(e.without_url()))?;
        let text = body.text.trim();
        Ok((!text.is_empty()).then(|| text.to_string()))
    }
}

/// Mono 16-bit PCM WAV.
fn wav(pcm: &[f32], rate: u32) -> Vec<u8> {
    let data = f32_to_i16_bytes(pcm);
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_describes_the_samples() {
        let w = wav(&[0.0, 0.5, -0.5], 16_000);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 6);
        assert_eq!(w.len(), 44 + 6);
    }
}
