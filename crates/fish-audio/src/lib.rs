//! # `fish-audio` — Fish Audio TTS, streaming
//!
//! [`FishTts`] (`SpeechSynth`): `POST /tts/stream/with-timestamp` with
//! `format = "pcm"` (16-bit mono) — an event stream whose events carry the
//! next audio (base64) and the word timings so far, played as they arrive
//! (first audio in ~0.7 s) — so the ledger knows exactly which words were
//! heard. The model goes in the `model` header (e.g. `s2.1-pro`), the voice as
//! `reference_id`. S2 models perform `[bracket]` tags in the text; [`TAGS`]
//! is Fish's full documented vocabulary, which the LLM is offered. Same error
//! policy as the other backends: network, 408/429/5xx are transient.

use std::collections::BTreeMap;

use async_trait::async_trait;
use base64::Engine;
use futures::StreamExt;
use tokio::sync::mpsc;
use vesper::audio::i16_bytes_to_f32;
use vesper::trace::{Task, Usage};
use vesper_http::Http;
use vesper::traits::{audio_tags, SpeechSynth, TagKind, Voiced, Word};

pub const BASE_URL: &str = "https://api.fish.audio/v1";

/// Every tag Fish Audio documents for S2 models (docs.fish.audio → Emotion
/// Control: 24 basic + 25 advanced emotions, 6 tone markers, 11 audio effects,
/// 5 special effects), grouped for the LLM.
pub const TAGS: &[(TagKind, &[&str])] = &[
    (TagKind::Emotion, &[
        // basic
        "happy", "sad", "angry", "excited", "calm", "nervous", "confident", "surprised", "satisfied", "delighted", "scared", "worried",
        "upset", "frustrated", "depressed", "empathetic", "embarrassed", "disgusted", "moved", "proud", "relaxed", "grateful", "curious", "sarcastic",
        // advanced
        "disdainful", "unhappy", "anxious", "hysterical", "indifferent", "uncertain", "doubtful", "confused", "disappointed", "regretful",
        "guilty", "ashamed", "jealous", "envious", "hopeful", "optimistic", "pessimistic", "nostalgic", "lonely", "bored", "contemptuous",
        "sympathetic", "compassionate", "determined", "resigned",
    ]),
    (TagKind::Tone, &["in a hurry tone", "shouting", "screaming", "whispering", "soft tone", "emphasis"]),
    (TagKind::Sound, &[
        "laughing", "chuckling", "sobbing", "crying loudly", "sighing", "groaning", "panting", "gasping", "yawning", "snoring", "clear throat",
        "audience laughing", "background laughter", "crowd laughing",
    ]),
    (TagKind::Pause, &["break", "long-break"]),
];

pub struct FishTts {
    base: String,
    api_key: String,
    model: String,
    voice: String,
    sample_rate: u32,
    speed: f32,
    http: Http,
}

impl FishTts {
    /// `voice`: a Fish Audio voice model id (`reference_id`); `sample_rate`:
    /// one Fish serves as PCM (8000, 16000, 24000, 32000, 44100); `http`: the
    /// transport every call goes through.
    pub fn new(base_url: &str, api_key: &str, model: &str, voice: &str, sample_rate: u32, speed: f32, http: Http) -> anyhow::Result<Self> {
        anyhow::ensure!(!api_key.trim().is_empty(), "TTS: Fish Audio needs an api_key");
        anyhow::ensure!(!model.trim().is_empty(), "TTS: model is empty");
        anyhow::ensure!(!voice.trim().is_empty(), "TTS: voice (a Fish Audio voice model id) is empty");
        anyhow::ensure!(matches!(sample_rate, 8_000 | 16_000 | 24_000 | 32_000 | 44_100), "TTS: Fish Audio PCM rates are 8000/16000/24000/32000/44100");
        let base = if base_url.trim().is_empty() { BASE_URL } else { base_url.trim_end_matches('/') };
        Ok(Self { base: base.into(), api_key: api_key.trim().into(), model: model.trim().into(), voice: voice.trim().into(), sample_rate, speed, http })
    }
}

#[async_trait]
impl SpeechSynth for FishTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let (tx, mut rx) = mpsc::channel(256);
        self.synthesize_stream(text, &tx).await?;
        drop(tx);
        let mut pcm = Vec::new();
        while let Some(piece) = rx.recv().await {
            pcm.extend(piece.pcm);
        }
        Ok(pcm)
    }

    async fn synthesize_stream(&self, text: &str, out: &mpsc::Sender<Voiced>) -> anyhow::Result<()> {
        if audio_tags(text).0.is_empty() {
            return Ok(()); // only tags: nothing to say
        }
        let mut body = serde_json::json!({
            "text": text.trim(),
            "reference_id": self.voice,
            "format": "pcm",
            "sample_rate": self.sample_rate,
            "latency": "balanced",
        });
        if self.speed != 1.0 {
            body["prosody"] = serde_json::json!({ "speed": self.speed });
        }
        let mut chunks = self
            .http
            .call(Task::Tts, "fish", &self.base, &self.model, "TTS")
            .post(format!("{}/tts/stream/with-timestamp", self.base))
            .bearer(&self.api_key)
            .header("model", &self.model)
            .json(&body)?
            .usage(Usage { chars: Some(text.trim().chars().count() as u64), ..Usage::default() })
            .audio_events(self.sample_rate, "audio_base64")
            .stream()
            .await?;
        let (mut events, mut timings) = (Events::default(), Timings::default());
        while let Some(chunk) = chunks.next().await {
            for event in events.push(&chunk?) {
                let words = timings.update(&event);
                let pcm = event["audio_base64"].as_str().map(|b| events.pcm(b)).transpose()?.unwrap_or_default();
                if (pcm.is_empty() && words.is_empty()) || out.send(Voiced { pcm, words }).await.is_ok() {
                    continue;
                }
                return Ok(()); // nobody listens any more (barge-in)
            }
        }
        Ok(())
    }

    fn sample_rate_hz(&self) -> u32 {
        self.sample_rate
    }

    fn voice_tags(&self) -> &'static [(TagKind, &'static [&'static str])] {
        TAGS
    }

    /// S2 models take natural-language cues too (docs.fish.audio → Emotion
    /// Control: "not limited to a fixed set of tags"), at word level.
    fn free_form_tags(&self) -> bool {
        true
    }
}

/// `data:` events out of the streamed body, and their audio as samples.
#[derive(Default)]
struct Events {
    buf: Vec<u8>,
    /// A sample split across two events.
    odd: Option<u8>,
}

impl Events {
    fn push(&mut self, chunk: &[u8]) -> Vec<serde_json::Value> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(json) = line.trim().strip_prefix("data:").and_then(|d| serde_json::from_str(d.trim()).ok()) {
                events.push(json);
            }
        }
        events
    }

    fn pcm(&mut self, b64: &str) -> anyhow::Result<Vec<f32>> {
        let mut bytes: Vec<u8> = self.odd.take().into_iter().collect();
        bytes.extend(base64::engine::general_purpose::STANDARD.decode(b64)?);
        if bytes.len() % 2 == 1 {
            self.odd = bytes.pop();
        }
        Ok(i16_bytes_to_f32(&bytes))
    }
}

/// The word timings so far: each text chunk's latest snapshot (Fish
/// replaces, never appends), placed on the sentence's audio timeline.
#[derive(Default)]
struct Timings(BTreeMap<u64, Vec<Word>>);

impl Timings {
    /// Take in `event`'s alignment; the whole timeline if it changed, else
    /// nothing.
    fn update(&mut self, event: &serde_json::Value) -> Vec<Word> {
        let Some(segments) = event["alignment"]["segments"].as_array() else { return Vec::new() };
        let offset = event["chunk_audio_offset_sec"].as_f64().unwrap_or(0.0);
        let words: Vec<Word> = segments
            .iter()
            .filter_map(|s| {
                let text = s["text"].as_str()?.trim();
                let at = |k: &str| s[k].as_f64().map(|t| (t + offset) as f32);
                (!text.is_empty()).then(|| Some(Word { text: text.to_string(), start: at("start")?, end: at("end")? })).flatten()
            })
            .collect();
        let seq = event["chunk_seq"].as_u64().unwrap_or(0);
        if self.0.get(&seq) == Some(&words) {
            return Vec::new();
        }
        self.0.insert(seq, words);
        self.0.values().flatten().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_split_across_chunks_yield_audio_and_the_latest_timings() {
        let mut events = Events::default();
        let mut timings = Timings::default();
        let one = r#"data: {"audio_base64":"AQID","chunk_seq":0,"chunk_audio_offset_sec":0.0,"alignment":{"segments":[{"text":"Hello","start":0,"end":0.24}]}}"#;
        let two = r#"data: {"audio_base64":"BA==","chunk_seq":1,"chunk_audio_offset_sec":0.5,"alignment":{"segments":[{"text":"world","start":0.1,"end":0.3}]}}"#;
        let body = format!("{one}\n\n{two}\n\n");
        let (a, b) = body.split_at(40);
        assert!(events.push(a.as_bytes()).is_empty(), "no complete line yet");
        let got = events.push(b.as_bytes());
        assert_eq!(got.len(), 2);
        // 3 bytes, then 1: the odd byte waits for the next event.
        assert_eq!(events.pcm(got[0]["audio_base64"].as_str().unwrap()).unwrap().len(), 1);
        assert_eq!(events.pcm(got[1]["audio_base64"].as_str().unwrap()).unwrap().len(), 1);
        assert_eq!(timings.update(&got[0]), vec![Word { text: "Hello".into(), start: 0.0, end: 0.24 }]);
        let all = timings.update(&got[1]);
        assert_eq!(all[1], Word { text: "world".into(), start: 0.6, end: 0.8 }, "placed after the chunk's offset");
        assert!(timings.update(&got[1]).is_empty(), "an unchanged snapshot is no news");
    }

    #[test]
    fn every_documented_tag_is_offered() {
        let n: usize = TAGS.iter().map(|(_, t)| t.len()).sum();
        assert_eq!(n, 24 + 25 + 6 + 11 + 5, "Fish documents 71 tags");
    }
}
