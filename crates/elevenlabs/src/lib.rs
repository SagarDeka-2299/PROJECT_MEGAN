//! # `elevenlabs` — ElevenLabs STT and TTS
//!
//! | Type | Core trait | Endpoint |
//! |---|---|---|
//! | [`ElevenStt`] | `SpeechDecoder` | `POST /speech-to-text` (Scribe; `tag_audio_events` → `(laughter)`) |
//! | [`ElevenTts`] | `SpeechSynth` | `POST /text-to-speech/{voice}` (raw PCM) |
//!
//! Audio tags (`[laughs]`, `[whispers]`) are voiced by `eleven_v3*` /
//! `eleven_v4*` models and stripped for the rest, so they are never read out.
//! Same error policy as `openai-compat`: network, 408/429/5xx are transient.

use async_trait::async_trait;
use serde::Deserialize;
use vesper::audio::{f32_to_i16_bytes, i16_bytes_to_f32, rms, wav};
use vesper::trace::Task;
use vesper_http::Http;
use vesper::error::transient;
use vesper::traits::{audio_tags, SpeechDecoder, SpeechSynth, TagKind};

pub const BASE_URL: &str = "https://api.elevenlabs.io/v1";

/// One ElevenLabs endpoint: `{base_url}/{path}` with the `xi-api-key` header.
struct Api {
    base_url: String,
    api_key: String,
    model: String,
    http: Http,
}

impl Api {
    fn new(task: &str, base_url: &str, api_key: &str, model: &str, http: Http) -> anyhow::Result<Self> {
        anyhow::ensure!(!api_key.trim().is_empty(), "{task}: ElevenLabs needs an api_key");
        anyhow::ensure!(!model.trim().is_empty(), "{task}: model is empty");
        let base_url = if base_url.trim().is_empty() { BASE_URL } else { base_url.trim_end_matches('/') };
        Ok(Self { base_url: base_url.into(), api_key: api_key.trim().into(), model: model.into(), http })
    }

    /// One call to `{base_url}/{path}` with the `xi-api-key` header.
    fn call(&self, task: Task, what: &str, path: &str) -> vesper_http::Call {
        self.http.call(task, "elevenlabs", &self.base_url, &self.model, what).post(format!("{}/{path}", self.base_url)).header("xi-api-key", &self.api_key)
    }
}

/// Scribe STT, one utterance per call; non-verbal sounds come back tagged.
pub struct ElevenStt {
    api: Api,
    /// ISO-639 hint; empty = detect.
    language: String,
    sample_rate: u32,
}

impl ElevenStt {
    /// `sample_rate` is the rate of the audio the pipeline hands over.
    pub fn new(base_url: &str, api_key: &str, model: &str, language: &str, sample_rate: u32, http: Http) -> anyhow::Result<Self> {
        Ok(Self { api: Api::new("STT", base_url, api_key, model, http)?, language: language.trim().into(), sample_rate })
    }
}

#[derive(Deserialize)]
struct Transcription {
    text: String,
}

#[async_trait]
impl SpeechDecoder for ElevenStt {
    async fn transcribe(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        if rms(pcm) < 0.005 {
            return Ok(None);
        }
        let mut fields = vec![("model_id", self.api.model.clone()), ("tag_audio_events", "true".to_string())];
        if !self.language.is_empty() {
            fields.push(("language_code", self.language.clone()));
        }
        let file = ("speech.wav", wav(pcm, self.sample_rate), "audio/wav");
        let raw = self.api.call(Task::Stt, "STT", "speech-to-text").multipart_audio(&fields, file, &f32_to_i16_bytes(pcm), self.sample_rate)?.send().await?;
        let body: Transcription = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("STT: bad response: {e}")))?;
        let text = body.text.trim();
        Ok((!text.is_empty()).then(|| text.to_string()))
    }
}

pub struct ElevenTts {
    api: Api,
    voice: String,
    sample_rate: u32,
    speed: f32,
}

impl ElevenTts {
    /// `sample_rate` must be one ElevenLabs serves as `pcm_{rate}`
    /// (8000, 16000, 22050, 24000, 44100).
    pub fn new(base_url: &str, api_key: &str, model: &str, voice: &str, sample_rate: u32, speed: f32, http: Http) -> anyhow::Result<Self> {
        anyhow::ensure!(!voice.trim().is_empty(), "TTS: voice (an ElevenLabs voice_id) is empty");
        anyhow::ensure!(matches!(sample_rate, 8_000 | 16_000 | 22_050 | 24_000 | 44_100), "TTS: ElevenLabs PCM rates are 8000/16000/22050/24000/44100");
        Ok(Self { api: Api::new("TTS", base_url, api_key, model, http)?, voice: voice.trim().into(), sample_rate, speed })
    }

    fn voices_tags(&self) -> bool {
        self.api.model.starts_with("eleven_v3") || self.api.model.starts_with("eleven_v4")
    }
}

#[async_trait]
impl SpeechSynth for ElevenTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let (words, _) = audio_tags(text);
        if words.is_empty() && !self.voices_tags() {
            return Ok(Vec::new());
        }
        let text = if self.voices_tags() { text.trim().to_string() } else { words };
        let mut body = serde_json::json!({ "text": text, "model_id": self.api.model });
        if self.speed != 1.0 {
            body["voice_settings"] = serde_json::json!({ "speed": self.speed });
        }
        let bytes = self
            .api
            .call(Task::Tts, "TTS", &format!("text-to-speech/{}?output_format=pcm_{}", self.voice, self.sample_rate))
            .json(&body)?
            .usage(vesper::trace::Usage { chars: Some(text.chars().count() as u64), ..Default::default() })
            .audio_out(self.sample_rate)
            .send()
            .await?;
        Ok(i16_bytes_to_f32(&bytes))
    }

    fn sample_rate_hz(&self) -> u32 {
        self.sample_rate
    }

    fn voice_tags(&self) -> &'static [(TagKind, &'static [&'static str])] {
        if self.voices_tags() { TAGS } else { &[] }
    }
}

/// Audio tags v3 / v4 voices perform (they take free-form tags; these are
/// the dependable ones for a conversational voice).
const TAGS: &[(TagKind, &[&str])] = &[
    (TagKind::Emotion, &["excited", "curious", "surprised", "sarcastic", "happy", "sad", "thoughtful", "warmly", "apologetic"]),
    (TagKind::Tone, &["whispers"]),
    (TagKind::Sound, &["laughs", "chuckles", "sighs", "exhales"]),
];