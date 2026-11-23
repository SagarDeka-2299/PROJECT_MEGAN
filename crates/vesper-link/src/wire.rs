//! # Speech models by config alone
//!
//! A provider's `[[providers.<name>.stt]]` and `[[providers.<name>.tts]]` tables
//! say how to reach its speech models — the connection, what to send, where
//! the answer is — so a new provider or model is a config change, not code
//! (`vesper-wire` runs them). The first table whose `models` match a model
//! serves it.
//!
//! - `transport`: `ws` (WebSocket, frames `json` or `msgpack`) or `http`
//!   (POST; the answer as one JSON body, an event stream — SSE `data:` lines
//!   or one JSON per line — or raw audio).
//! - Templates are JSON (TOML tables). A string that is exactly `{name}` takes
//!   the value itself (a number, a list); elsewhere `{name}` is replaced in
//!   the text. Names: `key`, `model`, `voice`, `text`, `language` (as set),
//!   `languages` (the same as a list), `rate`, `speed`, `audio` (the audio:
//!   base64 16-bit PCM, raw bytes in `msgpack`), `wav` (base64 WAV).
//! - Answers are found by JSON pointer (`/serverContent/inputTranscription/text`).
//!
//! [`GEMINI`] is a worked example (and the default for the `gemini` provider).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Speech to text over a `ws` stream (the call's audio as it is captured) or
/// one `http` request per utterance.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SttWire {
    /// Model ids it serves (`*` matches anything); empty: every model.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// `ws` | `http`.
    pub transport: String,
    pub url: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// `ws`: `json` (default) | `msgpack`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub frames: String,
    /// `ws`: sent once, on connecting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<Value>,
    /// `ws`: audio waits for a message with this pointer (empty: ready at once).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ready: String,
    /// `ws`: each piece of audio: a template with `{audio}`, or `"binary"`
    /// (raw 16-bit PCM frames).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<Value>,
    /// `ws`: audio is sent in pieces of this length (0: as captured).
    #[serde(skip_serializing_if = "is_zero")]
    pub chunk_ms: u32,
    /// `ws`: sent when the user stops speaking, so the provider finishes the text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Value>,
    /// `ws`: sent every `keepalive_s` seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keepalive: Option<Value>,
    #[serde(skip_serializing_if = "is_zero")]
    pub keepalive_s: u32,
    /// `ws`: sent before closing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Value>,
    /// `ws`: the words so far (shown while the user speaks).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub interim: String,
    /// `ws`: finished text (each piece is added) · `http`: the transcript.
    pub text: String,
    /// `ws`: a message with this pointer (not `false`) ends the utterance's
    /// text. Empty: it ends `settle_ms` after the last word, once nothing is
    /// left half-heard.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub done: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub settle_ms: u32,
    /// `ws`: the longest wait for an utterance's text after `end`.
    #[serde(skip_serializing_if = "is_zero")]
    pub finalize_ms: u32,
    /// `ws`: reconnect between utterances once a connection is this old (the
    /// provider's session limit; 0: never).
    #[serde(skip_serializing_if = "is_zero")]
    pub session_s: u32,
    /// `http`: the request body: a template, or `"wav"` / `"pcm"` (the audio itself).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

/// Text to speech: one `http` request or `ws` connection per sentence.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TtsWire {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// `ws` | `http`.
    pub transport: String,
    pub url: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub frames: String,
    /// `http`: the request body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    /// `http`: `raw` (audio, the default) | `events` (SSE or one JSON per
    /// line) | `json` (one body).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub response: String,
    /// `ws`: sent once, on connecting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<Value>,
    /// `ws`: the sentence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send: Option<Value>,
    /// `ws`: sent after the sentence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Value>,
    /// Where the audio is: a pointer to base64 in each message / event / body,
    /// or `binary` (`ws`: binary frames are audio).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio: String,
    /// `ws`: a message with this pointer (not `false`) ends the sentence;
    /// empty: the provider closes the connection.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub done: String,
    /// `pcm16` (16-bit little-endian, the default) | `wav`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// The audio's rate (0: `tts.sample_rate`).
    #[serde(skip_serializing_if = "is_zero")]
    pub sample_rate: u32,
    /// How the LLM must write for this voice; empty: plain text, no tags.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub guide: String,
}

/// How a provider lists its models: one GET, then pointers into the answer.
/// `{base}` (its API address) and `{key}` fill the URL and headers.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelList {
    pub url: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// The list in the answer (empty: the answer is the list).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub items: String,
    /// In each item.
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Removed from the front of each id (`models/`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub trim: String,
    /// TTS: the voices it lists.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub voices: String,
    /// US dollars per token, in and out.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub price_in: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub price_out: String,
    /// Which models are for which task (`stt`, `llm`, `tts`, `judge`,
    /// `fillers`). A task without one lists every model.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tasks: BTreeMap<String, ListFilter>,
}

/// How a provider lists its voices (for its TTS models): one GET, then
/// pointers into each item. `{base}` and `{key}` as in [`ModelList`].
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceList {
    pub url: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub items: String,
    /// What `tts.voice` is set to.
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// What it sounds like.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub about: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gender: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub accent: String,
    /// More pages: where the answer says the next page's token, and the
    /// query parameter that asks for it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub next: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub page_param: String,
}

impl VoiceList {
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(["https://", "http://", "{base}"].iter().any(|s| self.url.starts_with(s)), "url must start with https://, http:// or {{base}}");
        for (name, p) in [("items", &self.items), ("id", &self.id), ("name", &self.name), ("about", &self.about), ("language", &self.language), ("gender", &self.gender), ("accent", &self.accent), ("next", &self.next)] {
            pointer(name, p)?;
        }
        anyhow::ensure!(!self.id.is_empty(), "id: where each voice's id is");
        Ok(())
    }
}

/// The models of one task: all of them must hold.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ListFilter {
    /// Another address for this task's list.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// The id matches (`*` matches anything).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// The field at this pointer holds `has` (in a list, or equal); with
    /// `has` empty, it is there and not empty.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub field: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub has: String,
}

impl ModelList {
    /// The OpenAI-compatible list, `GET {base}/models`.
    pub fn openai() -> Self {
        Self { url: "{base}/models".into(), headers: BTreeMap::from([("Authorization".into(), "Bearer {key}".into())]), items: "/data".into(), id: "/id".into(), ..Self::default() }
    }

    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(["https://", "http://", "{base}"].iter().any(|s| self.url.starts_with(s)), "url must start with https://, http:// or {{base}}");
        for (name, p) in [("items", &self.items), ("id", &self.id), ("name", &self.name), ("voices", &self.voices), ("price_in", &self.price_in), ("price_out", &self.price_out)] {
            pointer(name, p)?;
        }
        anyhow::ensure!(!self.id.is_empty(), "id: where each model's id is");
        for (task, f) in &self.tasks {
            anyhow::ensure!(matches!(task.as_str(), "stt" | "llm" | "tts" | "judge" | "fillers"), "tasks: `{task}` is not a task");
            pointer("field", &f.field)?;
        }
        Ok(())
    }

    /// Whether `item` (with id `id`) is one of `task`'s models.
    pub fn fits(&self, task: &str, id: &str, item: &Value) -> bool {
        let Some(f) = self.tasks.get(task) else { return true };
        if !f.id.is_empty() && !matches(&f.id, id) {
            return false;
        }
        if f.field.is_empty() {
            return true;
        }
        match (item.pointer(&f.field), f.has.as_str()) {
            (None | Some(Value::Null), _) => false,
            (Some(v), "") => !matches!(v, Value::Array(a) if a.is_empty()) && v.as_str() != Some("") && *v != Value::Bool(false),
            (Some(Value::Array(a)), has) => a.iter().any(|x| x.as_str() == Some(has) || same_json(x, has)),
            (Some(Value::String(s)), has) => s == has,
            (Some(v), has) => same_json(v, has),
        }
    }
}

/// Whether `v` written as JSON is `text` (`3`, `true`).
fn same_json(v: &Value, text: &str) -> bool {
    serde_json::to_string(v).is_ok_and(|s| s == text)
}

/// OpenRouter's lists: one per kind of output, narrowed as its models page does.
pub const OPENROUTER_LIST: &str = r#"
url = "{base}/models"
items = "/data"
id = "/id"
name = "/name"
voices = "/supported_voices"
price_in = "/pricing/prompt"
price_out = "/pricing/completion"
[tasks]
stt = { url = "{base}/models?output_modalities=transcription" }
llm = { url = "{base}/models?output_modalities=text", field = "/supported_parameters", has = "tools" }
tts = { url = "{base}/models?output_modalities=speech", field = "/supported_voices" }
judge = { url = "{base}/models?output_modalities=decisions", field = "/endpoints", has = "/api/alpha/decisions" }
fillers = { url = "{base}/models?output_modalities=decisions", field = "/architecture/input_modalities", has = "audio" }
"#;

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `id` against a pattern where `*` matches anything.
pub fn matches(pattern: &str, id: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == id;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !id.starts_with(first) || !id[first.len()..].ends_with(last) || id.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &id[first.len()..id.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// The first of `list` whose `models` match `model`.
pub fn pick<'a, T>(list: &'a [T], models: fn(&T) -> &[String], model: &str) -> Option<&'a T> {
    list.iter().find(|w| models(w).is_empty() || models(w).iter().any(|p| matches(p, model.trim())))
}

fn transport(t: &str, url: &str, frames: &str) -> anyhow::Result<()> {
    anyhow::ensure!(matches!(t, "ws" | "http"), "transport must be `ws` or `http`");
    let scheme = if t == "ws" { ["wss://", "ws://"] } else { ["https://", "http://"] };
    anyhow::ensure!(scheme.iter().any(|s| url.starts_with(s)), "url must start with {} or {}", scheme[0], scheme[1]);
    anyhow::ensure!(matches!(frames, "" | "json" | "msgpack"), "frames must be `json` or `msgpack`");
    Ok(())
}

fn pointer(name: &str, p: &str) -> anyhow::Result<()> {
    anyhow::ensure!(p.is_empty() || p.starts_with('/'), "{name} must be a JSON pointer, like `/a/b`");
    Ok(())
}

impl SttWire {
    pub fn check(&self) -> anyhow::Result<()> {
        transport(&self.transport, &self.url, &self.frames)?;
        for (name, p) in [("ready", &self.ready), ("interim", &self.interim), ("text", &self.text), ("done", &self.done)] {
            pointer(name, p)?;
        }
        anyhow::ensure!(!self.text.is_empty(), "text: where the transcript is");
        if self.transport == "ws" {
            anyhow::ensure!(self.audio.is_some(), "audio: how audio is sent");
        } else {
            anyhow::ensure!(self.body.is_some(), "body: the request");
        }
        Ok(())
    }
}

impl TtsWire {
    pub fn check(&self) -> anyhow::Result<()> {
        transport(&self.transport, &self.url, &self.frames)?;
        anyhow::ensure!(matches!(self.format.as_str(), "" | "pcm16" | "wav"), "format must be `pcm16` or `wav`");
        pointer("done", &self.done)?;
        anyhow::ensure!(self.audio.is_empty() || self.audio == "binary" || self.audio.starts_with('/'), "audio must be `binary` or a JSON pointer");
        if self.transport == "ws" {
            anyhow::ensure!(self.send.is_some(), "send: the sentence's message");
            anyhow::ensure!(!self.audio.is_empty(), "audio: where the audio is");
        } else {
            anyhow::ensure!(self.body.is_some(), "body: the request");
            anyhow::ensure!(matches!(self.response.as_str(), "" | "raw" | "events" | "json"), "response must be `raw`, `events` or `json`");
            anyhow::ensure!(matches!(self.response.as_str(), "" | "raw") || self.audio.starts_with('/'), "audio: the pointer to the audio in each answer");
        }
        Ok(())
    }
}

/// Google AI Studio (Gemini API): live transcription over its WebSocket,
/// speech streamed by `streamGenerateContent` (first audio in ~1.7 s; the
/// Interactions API took ~5 s).
pub const GEMINI: &str = r#"
[[stt]]
models = ["*-live"]
transport = "ws"
url = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={key}"
start = { setup = { model = "models/{model}", generationConfig = { responseModalities = ["TEXT"] }, inputAudioTranscription = { languageCodes = "{languages}" } } }
ready = "/setupComplete"
audio = { realtimeInput = { audio = { data = "{audio}", mimeType = "audio/pcm;rate={rate}" } } }
chunk_ms = 100
end = { realtimeInput = { audioStreamEnd = true } }
interim = "/serverContent/interimInputTranscription/text"
text = "/serverContent/inputTranscription/text"
done = "/serverContent/generationComplete"
finalize_ms = 3000
session_s = 540

[[stt]]
transport = "http"
url = "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
headers = { x-goog-api-key = "{key}" }
body = { contents = [{ parts = [{ inline_data = { mime_type = "audio/wav", data = "{wav}" } }] }] }
text = "/candidates/0/content/parts/0/audioTranscription/text"

[[tts]]
transport = "http"
url = "https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse"
headers = { x-goog-api-key = "{key}" }
body = { contents = [{ parts = [{ text = "{text}" }] }], generationConfig = { responseModalities = ["AUDIO"], speechConfig = { voiceConfig = { prebuiltVoiceConfig = { voiceName = "{voice}" } } } } }
response = "events"
audio = "/candidates/0/content/parts/0/inlineData/data"
sample_rate = 24000
guide = """
Voice cues: this voice reads your words exactly as written, and performs human sounds written in angle brackets.
- Write only the words to be spoken. Put a sound tag at the exact point it happens: "<chuckle> Oh, that's a good one." Most sentences need none; use at most one or two in a sentence, only where a person would really make that sound.
- Sounds it performs: <laugh>, <chuckle>, <giggle>, <sigh>, <exhales>, <breath>, <gasp>, <phew>, <tsk>, <groan>, <yawn>, <throat-clearing>, <whispers> (what follows is whispered).
- Pauses: commas, dashes (--) and ellipses (...) give a natural hesitation; <short pause> or <long pause> make a clear stop: "Let me think... <short pause> Okay, here it is."
- Stress a key word by writing it in capitals: "That is a VERY good question." Rarely, one word at a time.
- In any language (Hindi, Assamese…), keep the tags in English: "<laugh> হয়, ঠিক আছে।"
- Only human sounds: never sound effects (applause, music, a door). Never describe how you speak — no stage directions like (cheerfully) or *smiles* — and never use square brackets."""

[list]
url = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000"
headers = { x-goog-api-key = "{key}" }
items = "/models"
id = "/name"
name = "/displayName"
trim = "models/"
[list.tasks]
stt = { id = "*transcribe*" }
tts = { id = "*-tts" }
llm = { field = "/supportedGenerationMethods", has = "generateContent" }
judge = { field = "/supportedGenerationMethods", has = "generateContent" }

[voices]
url = "https://generativelanguage.googleapis.com/v1beta/voices?pageSize=1000"
headers = { x-goog-api-key = "{key}" }
items = "/voices"
id = "/id"
name = "/display_name"
about = "/description"
language = "/language_code"
gender = "/gender"
accent = "/accent"
next = "/next_page_token"
page_param = "pageToken"

[[models]]
id = "gemini-3.5-transcribe-live"
kind = "stt"
name = "Gemini 3.5 Transcribe Live"
price = "$3.50 in · $21 out / 1M · Live, 85+ languages (Assamese too), even mixed"

[[models]]
id = "gemini-3.8-flash-tts"
kind = "tts"
name = "Gemini 3.8 Flash TTS"
price = "$0.50 in · $9 out / 1M · 130+ languages (Assamese too)"
voice = "Kore"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_model_ids() {
        assert!(matches("*-live", "gemini-3.5-transcribe-live"));
        assert!(!matches("*-live", "gemini-3.5-transcribe"));
        assert!(matches("gemini-*-tts", "gemini-3.8-flash-tts"));
        assert!(matches("a*b*c", "aXbYc") && !matches("a*b*c", "aXc") && !matches("ab*ba", "aba"));
        assert!(matches("exact", "exact") && !matches("exact", "exactly"));
    }

    #[test]
    fn the_gemini_example_is_valid() {
        #[derive(Deserialize)]
        struct Example {
            stt: Vec<SttWire>,
            tts: Vec<TtsWire>,
            list: ModelList,
            voices: VoiceList,
        }
        let e: Example = toml::from_str(GEMINI).unwrap();
        e.stt.iter().try_for_each(SttWire::check).unwrap();
        let open: ModelList = toml::from_str(OPENROUTER_LIST).unwrap();
        open.check().unwrap();
        let tts = serde_json::json!({ "id": "x", "supported_voices": ["a"] });
        assert!(open.fits("tts", "x", &tts) && !open.fits("tts", "x", &serde_json::json!({ "supported_voices": [] })));
        assert!(open.fits("llm", "x", &serde_json::json!({ "supported_parameters": ["tools", "seed"] })) && !open.fits("llm", "x", &serde_json::json!({})));
        assert!(open.fits("fillers", "x", &serde_json::json!({ "architecture": { "input_modalities": ["text", "audio"] } })));
        e.tts.iter().try_for_each(TtsWire::check).unwrap();
        e.list.check().unwrap();
        e.voices.check().unwrap();
        assert!(e.list.fits("tts", "gemini-3.8-flash-tts", &Value::Null) && !e.list.fits("stt", "gemini-3.8-flash-tts", &Value::Null));
        assert_eq!(pick(&e.stt, |w| &w.models, "gemini-3.5-transcribe-live").unwrap().transport, "ws");
        assert_eq!(pick(&e.stt, |w| &w.models, "gemini-3.5-transcribe").unwrap().transport, "http");
    }

    /// A provider added in the file alone: it serves its tasks, survives a
    /// save, and the built-in Gemini tables are not written out.
    #[test]
    fn a_provider_from_config_alone_saves_and_loads() {
        let raw = r#"
[providers.acme]
base_url = "https://api.acme.test"
api_key = "k"
api = "custom"

[[providers.acme.tts]]
transport = "ws"
url = "wss://api.acme.test/tts?voice={voice}"
frames = "msgpack"
send = { text = "{text}", opts = { rate = "{rate}", tags = ["a", "b"] } }
audio = "binary"
done = "/event"
"#;
        let dir = std::env::temp_dir().join(format!("wire-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, raw).unwrap();
        let cfg = crate::AppConfig::load(&path).unwrap();
        cfg.validate().unwrap();
        let acme = cfg.provider("acme").unwrap();
        assert!(acme.serves("tts") && !acme.serves("stt") && !acme.serves("llm"));
        assert!(acme.tts_wire("any-model").is_some());
        assert!(cfg.provider("gemini").unwrap().stt_wire("gemini-3.5-transcribe-live").is_some());
        cfg.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("generativelanguage"), "{saved}");
        assert_eq!(crate::AppConfig::load(&path).unwrap().providers["acme"], cfg.providers["acme"]);
        std::fs::remove_dir_all(dir).ok();
    }
}
