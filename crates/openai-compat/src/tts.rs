//! TTS — `POST /audio/speech` with `response_format = "pcm"` (raw 16-bit mono).
//!
//! Audio tags (`[laughs]`) are never read out: `gpt-4o*` models get them as
//! delivery `instructions`, others drop them.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use futures::StreamExt;
use tokio::sync::mpsc;
use vesper::audio::{i16_bytes_to_f32, PcmPieces};
use vesper::traits::{audio_tags, SpeechSynth, TagKind, Voiced};

use crate::endpoint::{Endpoint, OPENAI_BASE_URL};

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
}

impl OpenAiTts {
    pub fn new(cfg: &TtsConfig, http: vesper_http::Http) -> anyhow::Result<Self> {
        anyhow::ensure!(!cfg.voice.trim().is_empty(), "TTS: voice is empty");
        anyhow::ensure!(cfg.sample_rate >= 8_000, "TTS: sample_rate must be >= 8000");
        Ok(Self {
            endpoint: Endpoint::new("TTS", &cfg.base_url, &cfg.api_key, &cfg.model, http)?,
            voice: cfg.voice.clone(),
            speed: cfg.speed,
            sample_rate: cfg.sample_rate,
        })
    }

    /// The request for this text and its length (none: there is nothing to say).
    fn request(&self, text: &str) -> Option<(SpeechRequest<'_>, u64)> {
        let (text, tags) = audio_tags(text);
        if text.is_empty() {
            return None;
        }
        let instructions = (!tags.is_empty() && self.endpoint.model.starts_with("gpt-4o")).then(|| format!("Delivery: {}.", tags.join(", ")));
        let chars = text.chars().count() as u64;
        Some((SpeechRequest { model: &self.endpoint.model, input: text, voice: &self.voice, response_format: "pcm", speed: self.speed, instructions }, chars))
    }
}

#[derive(Serialize)]
struct SpeechRequest<'a> {
    model: &'a str,
    input: String,
    voice: &'a str,
    response_format: &'static str,
    speed: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
}

#[async_trait]
impl SpeechSynth for OpenAiTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let Some((body, chars)) = self.request(text) else { return Ok(Vec::new()) };
        let bytes = self
            .endpoint
            .call(vesper::trace::Task::Tts, "TTS", "audio/speech")
            .json(&body)?
            .usage(vesper::trace::Usage { chars: Some(chars), ..Default::default() })
            .audio_out(self.sample_rate)
            .send()
            .await?;
        Ok(i16_bytes_to_f32(&bytes))
    }

    async fn synthesize_stream(&self, text: &str, out: &mpsc::Sender<Voiced>) -> anyhow::Result<()> {
        let Some((body, chars)) = self.request(text) else { return Ok(()) };
        let mut chunks = self
            .endpoint
            .call(vesper::trace::Task::Tts, "TTS", "audio/speech")
            .json(&body)?
            .usage(vesper::trace::Usage { chars: Some(chars), ..Default::default() })
            .audio_out(self.sample_rate)
            .stream()
            .await?;
        let mut pieces = PcmPieces::default();
        while let Some(chunk) = chunks.next().await {
            let pcm = pieces.push(&chunk?);
            if !pcm.is_empty() && out.send(Voiced { pcm, words: Vec::new() }).await.is_err() {
                return Ok(()); // nobody listens any more (barge-in)
            }
        }
        Ok(())
    }

    fn sample_rate_hz(&self) -> u32 {
        self.sample_rate
    }

    /// `gpt-4o*` voices take tags as delivery instructions (they cannot make
    /// non-speech sounds, so none are offered).
    fn voice_tags(&self) -> &'static [(TagKind, &'static [&'static str])] {
        const TAGS: &[(TagKind, &[&str])] = &[
            (TagKind::Emotion, &["excited", "curious", "surprised", "happy", "sad", "thoughtful", "warm", "apologetic", "sarcastic", "calm"]),
            (TagKind::Tone, &["whispering"]),
        ];
        if self.endpoint.model.starts_with("gpt-4o") { TAGS } else { &[] }
    }
}
