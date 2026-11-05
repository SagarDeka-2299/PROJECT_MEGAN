//! # `fish-audio` — Fish Audio TTS, streaming
//!
//! [`FishTts`] (`SpeechSynth`): `POST /tts/stream/with-timestamp` with
//! `format = "pcm"` (16-bit mono) — an event stream whose events carry the
//! next audio (base64) and the word timings so far, played as they arrive
//! (first audio in ~0.7 s) — so the ledger knows exactly which words were
//! heard. The model goes in the `model` header (e.g. `s2.1-pro`), the voice as
//! `reference_id`. S2 models perform `[bracket]` cues in the text; [`TAGS`]
//! is Fish's full documented vocabulary, which the LLM is offered. Same error
//! policy as the other backends: network, 408/429/5xx are transient.
//!
//! **Drama 3** (`drama-3`) is directed rather than tagged: free-form directions
//! and sounds in brackets, paired tags for single words, language and phoneme
//! tags ([`DRAMA_GUIDE`], which the LLM gets). Every model takes
//! [`FishOptions`]: delivery settings, more voices for dialogue
//! (`reference_id` as a list, `<|speaker:N|>` in the text) and pronunciations.
//!
//! [`FishTts::with_live`] (on by default): a whole reply over one WebSocket
//! ([`live`]) — sentences in as they are written, one audio stream out, no
//! wait between sentences (but no word timings).

use std::collections::BTreeMap;

use async_trait::async_trait;
use base64::Engine;
use futures::StreamExt;
use tokio::sync::mpsc;
use vesper::audio::i16_bytes_to_f32;
use vesper::trace::{Task, Usage};
use vesper_http::Http;
use vesper::traits::{audio_tags, LiveSpeech, SpeechSynth, TagKind, Voiced, Word};

mod live;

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

/// The rules for S2 models, from docs.fish.audio → Emotion Control ("Usage
/// Guidelines", "Advanced Techniques", "Best Practices"). The cue lists follow
/// in [`s2_guide`].
const S2_RULES: [&str; 2] = [
    "\n\nVoice and feeling (this voice performs cues in square brackets):\n\
- You sound like a person, not a reader. Put a cue at the start of a sentence where its feeling begins or changes: \"[happy] What a wonderful day!\" \
Keep one main feeling per sentence, matched to the moment and the user's mood. Do not tag every short line, and let feelings change gradually unless the moment turns suddenly.\n\
- Cues are natural language, not a fixed list. Write your own in a few plain lowercase words: [warm and happy], [whispers sweetly], [laughing nervously]. \
Set how strong a feeling is with a word: [slightly sad], [very excited].\n\
- These work as they are:",
    "\n- A tone or a sound can go anywhere, exactly where it happens. Put [emphasis] right before the word it stresses: \"This is [emphasis] really important.\"\n\
- Combine cues that agree, at most three in a sentence: \"[sad][whispering] I miss you so much.\" Never mix feelings that conflict.\n\
- After a sound, write what it sounds like: \"[laughing] Ha, ha, ha! That's a good one.\" Likewise heh, heh after [chuckling], sigh after [sighing], ugh after [groaning], huff, puff after [panting], gasp after [gasping], yawn after [yawning], ahem after [clear throat].\n\
- Use crowd and background sounds only when telling a story or performing.\n\
- Only when a name or term must be said a certain way, spell its sounds: <|phoneme_start|>EH1 N JH AH0 N IH1 R<|phoneme_end|> for one English word (Arpabet, with a stress digit on each vowel), tone-number pinyin for one Chinese syllable (gong1), romaji for Japanese.\n\
- Cues go in square brackets, never in parentheses. Never explain, describe or mention them, and never put anything else in square brackets.",
];

/// How the LLM writes for S2 models.
fn s2_guide() -> String {
    let lists: String = TAGS.iter().map(|(kind, tags)| format!("\n  - {}: {}", kind.label(), tags.iter().map(|t| format!("[{t}]")).collect::<Vec<_>>().join(", "))).collect();
    format!("{}{lists}{}", S2_RULES[0], S2_RULES[1])
}

/// How the LLM writes for Drama 3 (docs.fish.audio → Drama 3).
pub const DRAMA_GUIDE: &str = "\n\nVoice direction (a voice actor performs what you write; direct it in every reply):\n\
- Before the words they apply to, write a direction in square brackets, the way you would brief an actor: the emotion, the intent, the pace, who you are talking to. \
Be specific to this moment: [barely holding it together, forcing a smile] says far more than [sad]. Other examples: [warm, a little amused], [quietly, so nobody else hears], [fast, tripping over the words]. \
Directions may be in any language, whatever language you are speaking.\n\
- Start most sentences with a direction, and change it as the feeling changes. Sentences are voiced one at a time, so repeat a direction when it should carry on.\n\
- Put a sound or a pause in square brackets exactly where it happens: \"I'm fine. [shaky breath] Really. [small laugh] Go on.\" Any sound a person makes works: [sigh], [soft chuckle], [gasp], [short pause].\n\
- To change only certain words, wrap them in one of these: <whisper>, <emphasis>, <soft>, <fast>, <slow>, <stress>, <forceful>, as in \"It was <emphasis>never</emphasis> about the money.\" Close each one inside the same sentence, and do not nest them.\n\
- For a phrase in another language, wrap only those words in that language's name, in English: \"She said <french>Je voudrais une table pour deux.</french> The waiter smiled.\" Also <spanish>, <german>, <japanese>, <chinese>, <korean>, <italian>.\n\
- Only when a name or term must be said a certain way, spell its sounds: <|phoneme_start|>EH1 N JH AH0 N IH0 R<|phoneme_end|> (English: Arpabet, with a stress digit on each vowel; Chinese: pinyin; Japanese: romaji).\n\
- These are the only symbols you may write. Never explain, describe or mention directions or tags, and never put anything else in square or angle brackets.";

/// How a Fish voice performs beyond its voice and speed (all models).
#[derive(Debug, Clone, PartialEq)]
pub struct FishOptions {
    /// `low` | `balanced` | `normal` (best quality, slowest).
    pub latency: String,
    /// Expressiveness: higher is more varied (0 to 1).
    pub temperature: f32,
    pub top_p: f32,
    /// Output volume in dB (0: unchanged).
    pub volume: f32,
    pub normalize_loudness: bool,
    /// Fish's quality guard (the `quality-guard` feature).
    pub quality_guard: bool,
    /// More voices for dialogue: `(name, voice id)`.
    pub cast: Vec<(String, String)>,
    /// How to say a word: `(word, phonemes)`.
    pub pronunciations: Vec<(String, String)>,
}

impl Default for FishOptions {
    fn default() -> Self {
        Self { latency: "balanced".into(), temperature: 0.7, top_p: 0.7, volume: 0.0, normalize_loudness: true, quality_guard: false, cast: Vec::new(), pronunciations: Vec::new() }
    }
}

/// Models Fish documents: any other falls back to `s2.1-pro` without an error.
pub const MODELS: &[&str] = &["s1", "s2-pro", "s2.1-pro", "s2.1-pro-free", "drama-3"];

pub struct FishTts {
    base: String,
    api_key: String,
    model: String,
    voice: String,
    sample_rate: u32,
    speed: f32,
    /// Use the live endpoint for whole replies.
    live: bool,
    options: FishOptions,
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
        if !MODELS.contains(&model.trim()) {
            tracing::warn!(target: "fish", model = model.trim(), "not a model Fish documents: it may be served as s2.1-pro");
        }
        let base = if base_url.trim().is_empty() { BASE_URL } else { base_url.trim_end_matches('/') };
        Ok(Self { base: base.into(), api_key: api_key.trim().into(), model: model.trim().into(), voice: voice.trim().into(), sample_rate, speed, live: true, options: FishOptions::default(), http })
    }

    /// Voice whole replies over the live endpoint (`true`, the default) or
    /// one request per sentence.
    pub fn with_live(mut self, on: bool) -> Self {
        self.live = on;
        self
    }

    pub fn with_options(mut self, options: FishOptions) -> Self {
        self.options = options;
        self
    }

    /// The voice and format, as a request body (one-shot and live alike).
    fn request(&self, text: &str) -> serde_json::Value {
        let o = &self.options;
        let reference_id = if o.cast.is_empty() {
            serde_json::json!(self.voice)
        } else {
            serde_json::json!(std::iter::once(&self.voice).chain(o.cast.iter().map(|(_, voice)| voice)).collect::<Vec<_>>())
        };
        let mut body = serde_json::json!({
            "text": text,
            "reference_id": reference_id,
            "format": "pcm",
            "sample_rate": self.sample_rate,
            "latency": o.latency,
            "temperature": o.temperature,
            "top_p": o.top_p,
        });
        let mut prosody = serde_json::Map::new();
        if self.speed != 1.0 {
            prosody.insert("speed".into(), self.speed.into());
        }
        if o.volume != 0.0 {
            prosody.insert("volume".into(), o.volume.into());
        }
        if !o.normalize_loudness {
            prosody.insert("normalize_loudness".into(), false.into());
        }
        if !prosody.is_empty() {
            body["prosody"] = prosody.into();
        }
        if o.quality_guard {
            body["features"] = serde_json::json!(["quality-guard"]);
        }
        if !o.pronunciations.is_empty() {
            let items: Vec<_> = o.pronunciations.iter().map(|(word, phonemes)| serde_json::json!({ "key": word, "value": phonemes })).collect();
            body["pronunciation_dictionary"] = serde_json::json!([{ "items": items }]);
        }
        body
    }

    /// The voices the LLM can give lines to, for its guide.
    fn cast_guide(&self) -> String {
        if self.options.cast.is_empty() {
            return String::new();
        }
        let others: Vec<String> = self.options.cast.iter().enumerate().map(|(i, (name, _))| format!("<|speaker:{}|> is {name}", i + 1)).collect();
        format!(
            "\n- More voices: <|speaker:0|> is you; {}. Start every sentence with its speaker's tag, yours included, and put any direction after the tag. \
             Give other voices lines only when a character speaks, as in a story, a scene or role play.",
            others.join(", ")
        )
    }
}

impl FishTts {
    /// `text` spoken in the voice of `reference` (a WAV and what it says):
    /// zero-shot cloning. Inline reference audio only travels as MessagePack.
    /// Mono f32 at `rate`.
    pub async fn say_like(&self, text: &str, reference: &[u8], reference_text: &str, rate: u32) -> anyhow::Result<Vec<f32>> {
        let mut body = Vec::with_capacity(reference.len() + 256);
        msgpack::map(&mut body, 5);
        msgpack::str(&mut body, "text");
        msgpack::str(&mut body, text.trim());
        msgpack::str(&mut body, "references");
        msgpack::array(&mut body, 1);
        msgpack::map(&mut body, 2);
        msgpack::str(&mut body, "audio");
        msgpack::bin(&mut body, reference);
        msgpack::str(&mut body, "text");
        msgpack::str(&mut body, reference_text);
        msgpack::str(&mut body, "format");
        msgpack::str(&mut body, "pcm");
        msgpack::str(&mut body, "sample_rate");
        msgpack::uint(&mut body, rate as u64);
        msgpack::str(&mut body, "normalize");
        body.push(0xc3); // true
        let pcm = self
            .http
            .call(Task::Tts, "fish", &self.base, &self.model, "TTS (cloned voice)")
            .post(format!("{}/tts", self.base))
            .bearer(&self.api_key)
            .header("model", &self.model)
            .body("application/msgpack", body)
            .send()
            .await?;
        Ok(i16_bytes_to_f32(&pcm))
    }
}

/// The few MessagePack forms a cloning request needs (smallest encoding of each).
mod msgpack {
    pub fn map(b: &mut Vec<u8>, n: usize) {
        debug_assert!(n < 16);
        b.push(0x80 | n as u8);
    }
    pub fn array(b: &mut Vec<u8>, n: usize) {
        debug_assert!(n < 16);
        b.push(0x90 | n as u8);
    }
    pub fn str(b: &mut Vec<u8>, s: &str) {
        let n = s.len();
        match n {
            0..=31 => b.push(0xa0 | n as u8),
            32..=0xff => b.extend([0xd9, n as u8]),
            0x100..=0xffff => b.extend([0xda].into_iter().chain((n as u16).to_be_bytes())),
            _ => b.extend([0xdb].into_iter().chain((n as u32).to_be_bytes())),
        }
        b.extend_from_slice(s.as_bytes());
    }
    pub fn bin(b: &mut Vec<u8>, data: &[u8]) {
        let n = data.len();
        match n {
            0..=0xff => b.extend([0xc4, n as u8]),
            0x100..=0xffff => b.extend([0xc5].into_iter().chain((n as u16).to_be_bytes())),
            _ => b.extend([0xc6].into_iter().chain((n as u32).to_be_bytes())),
        }
        b.extend_from_slice(data);
    }
    pub fn uint(b: &mut Vec<u8>, v: u64) {
        match v {
            0..=0x7f => b.push(v as u8),
            0x80..=0xff => b.extend([0xcc, v as u8]),
            0x100..=0xffff => b.extend([0xcd].into_iter().chain((v as u16).to_be_bytes())),
            _ => b.extend([0xce].into_iter().chain((v as u32).to_be_bytes())),
        }
    }

    #[test]
    fn encodes_like_the_reference_library() {
        // python: msgpack.packb({'text':'Okay.','references':[{'audio':b'\x01\x02','text':'hi'}],'format':'pcm','sample_rate':16000,'normalize':True})
        let mut b = Vec::new();
        map(&mut b, 5);
        str(&mut b, "text");
        str(&mut b, "Okay.");
        str(&mut b, "references");
        array(&mut b, 1);
        map(&mut b, 2);
        str(&mut b, "audio");
        bin(&mut b, &[1, 2]);
        str(&mut b, "text");
        str(&mut b, "hi");
        str(&mut b, "format");
        str(&mut b, "pcm");
        str(&mut b, "sample_rate");
        uint(&mut b, 16_000);
        str(&mut b, "normalize");
        b.push(0xc3);
        let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
        assert_eq!(hex, "85a474657874a54f6b61792eaa7265666572656e6365739182a5617564696fc4020102a474657874a26869a6666f726d6174a370636dab73616d706c655f72617465cd3e80a96e6f726d616c697a65c3");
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
        let body = self.request(text.trim());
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

    fn streams_text(&self) -> bool {
        self.live
    }

    async fn live(&self, out: mpsc::Sender<Voiced>) -> anyhow::Result<Option<Box<dyn LiveSpeech>>> {
        if !self.live {
            return Ok(None);
        }
        let url = format!("{}/tts/live", self.base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1));
        let request = json_to_msgpack(&self.request(""));
        let trace = self.http.session(Task::Tts, "fish", &self.base, &self.model).opened("text/uri-list", url.as_bytes());
        let session = live::open(&url, &self.api_key, &self.model, request, self.sample_rate, out, trace).await?;
        Ok(Some(Box::new(session)))
    }

    fn voice_tags(&self) -> &'static [(TagKind, &'static [&'static str])] {
        TAGS
    }

    fn guide(&self) -> String {
        let main = if self.model.starts_with("drama") { DRAMA_GUIDE.to_string() } else { s2_guide() };
        main + &self.cast_guide()
    }
}

/// A JSON request body as MessagePack (what the live endpoint takes).
fn json_to_msgpack(v: &serde_json::Value) -> rmpv::Value {
    use rmpv::Value as M;
    match v {
        serde_json::Value::Null => M::Nil,
        serde_json::Value::Bool(b) => M::from(*b),
        serde_json::Value::Number(n) => n.as_u64().map(M::from).or_else(|| n.as_i64().map(M::from)).unwrap_or_else(|| M::from(n.as_f64().unwrap_or(0.0))),
        serde_json::Value::String(s) => M::from(s.as_str()),
        serde_json::Value::Array(a) => M::Array(a.iter().map(json_to_msgpack).collect()),
        serde_json::Value::Object(o) => M::Map(o.iter().map(|(k, v)| (M::from(k.as_str()), json_to_msgpack(v))).collect()),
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

    fn fish(model: &str) -> FishTts {
        FishTts::new("", "key", model, "me", 24_000, 1.0, Http::untraced().unwrap()).unwrap()
    }

    #[test]
    fn drama_gets_its_own_guide_and_the_others_keep_theirs() {
        let guide = fish("drama-3").guide();
        for wanted in ["[barely holding it together", "<whisper>", "<emphasis>", "<soft>", "<fast>", "<slow>", "<stress>", "<forceful>", "<french>", "<|phoneme_start|>", "[shaky breath]"] {
            assert!(guide.contains(wanted), "{wanted}");
        }
        let s2 = fish("s2.1-pro-free").guide();
        assert!(!s2.contains("<whisper>") && !s2.contains('\\'), "Drama's tags are not offered: {s2}");
        for (_, tags) in TAGS {
            for tag in *tags {
                assert!(s2.contains(&format!("[{tag}]")), "{tag}");
            }
        }
        for rule in ["[whispers sweetly]", "[slightly sad]", "[sad][whispering]", "at most three", "Ha, ha, ha", "[emphasis] really", "<|phoneme_start|>", "never in parentheses"] {
            assert!(s2.contains(rule), "{rule}");
        }
        assert!(!guide.contains("speaker:"), "no cast, no speakers");
        assert!(!guide.contains('\\'), "no stray backslashes: {guide}");
    }

    #[test]
    fn options_reach_the_request() {
        let plain = fish("drama-3").request("Hi.");
        assert_eq!(plain["reference_id"], "me", "one voice: a string");
        assert!(plain.get("prosody").is_none() && plain.get("features").is_none() && plain.get("pronunciation_dictionary").is_none(), "{plain}");
        let tuned = fish("drama-3").with_options(FishOptions {
            latency: "normal".into(),
            temperature: 0.5,
            top_p: 0.5,
            volume: -3.0,
            normalize_loudness: false,
            quality_guard: true,
            cast: vec![("Captain".into(), "cap".into())],
            pronunciations: vec![("Vesper".into(), "V EH1 S P ER0".into())],
        });
        let r = tuned.request("Hi.");
        assert_eq!(r["reference_id"], serde_json::json!(["me", "cap"]), "you are speaker 0");
        assert_eq!((r["latency"].as_str(), r["prosody"]["volume"].as_f64(), r["prosody"]["normalize_loudness"].as_bool()), (Some("normal"), Some(-3.0), Some(false)));
        assert_eq!(r["features"], serde_json::json!(["quality-guard"]));
        assert_eq!(r["pronunciation_dictionary"][0]["items"][0]["value"], "V EH1 S P ER0");
        assert!(tuned.guide().contains("<|speaker:1|> is Captain"));
    }

    #[test]
    fn every_documented_tag_is_offered() {
        let n: usize = TAGS.iter().map(|(_, t)| t.len()).sum();
        assert_eq!(n, 24 + 25 + 6 + 11 + 5, "Fish documents 71 tags");
    }

    /// Live: `FISH_API_KEY=… FISH_VOICE=… cargo test -p fish-audio live_reply -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_reply() {
        let var = |k| std::env::var(k).unwrap();
        let model = std::env::var("FISH_MODEL").unwrap_or_else(|_| "drama-3".into());
        let fish = FishTts::new("", &var("FISH_API_KEY"), &model, &var("FISH_VOICE"), 24_000, 1.0, Http::untraced().unwrap()).unwrap();
        let (tx, mut rx) = mpsc::channel(256);
        let t = std::time::Instant::now();
        let mut live = fish.live(tx).await.unwrap().expect("live mode");
        println!("opened in {} ms", t.elapsed().as_millis());
        let sentences = ["[warm, a little amused] Sure! Here is a short answer.", "[small laugh] It has <emphasis>three</emphasis> sentences.", "<whisper>This is the last one.</whisper>"];
        let reader = tokio::spawn(async move {
            let (mut samples, mut first, mut gaps) = (0usize, None, Vec::new());
            let mut last = std::time::Instant::now();
            while let Some(v) = rx.recv().await {
                first.get_or_insert_with(|| t.elapsed().as_millis());
                // Audio ahead of real time: how far the stream led playback when this piece came.
                let lead = samples as f64 / 24.0 - (t.elapsed().as_millis() as f64 - *first.as_ref().unwrap() as f64);
                if lead < 0.0 { gaps.push(lead as i64); }
                samples += v.pcm.len();
                last = std::time::Instant::now();
            }
            (samples, first, gaps, last)
        });
        for s in sentences {
            live.say(&format!("{s} ")).await.unwrap();
            live.flush().await.unwrap();
        }
        live.finish().await.unwrap();
        let (samples, first, gaps, _) = reader.await.unwrap();
        println!("first audio {} ms, {:.1} s of audio in {} ms, would-be gaps: {gaps:?}", first.unwrap(), samples as f64 / 24_000.0, t.elapsed().as_millis());
        assert!(samples > 24_000, "audio came back");
    }

    /// How soon audio starts when the reply streams in token by token, by
    /// when the session is told to speak.
    /// `FISH_API_KEY=… FISH_VOICE=… cargo test -p fish-audio live_tokens -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_tokens() {
        let var = |k| std::env::var(k).unwrap();
        let reply = "Sure! Claude Code is a coding assistant that lives in your terminal. It reads your files, writes code, and runs commands for you. Want me to go on?";
        let tokens: Vec<String> = reply.split_inclusive(' ').map(String::from).collect();
        for (name, flush_at_sentences) in [("flush at each sentence end", true), ("never flush (Fish decides)", false)] {
            let fish = FishTts::new("", &var("FISH_API_KEY"), "s2.1-pro-free", &var("FISH_VOICE"), 24_000, 1.0, Http::untraced().unwrap()).unwrap();
            let (tx, mut rx) = mpsc::channel(256);
            let mut live = fish.live(tx).await.unwrap().expect("live mode");
            let t = std::time::Instant::now();
            let reader = tokio::spawn(async move {
                let (mut samples, mut first, mut late) = (0usize, None::<u128>, 0f64);
                while let Some(v) = rx.recv().await {
                    let now = t.elapsed().as_millis();
                    let f = *first.get_or_insert(now);
                    late = late.max(now as f64 - f as f64 - samples as f64 / 24.0); // audio behind real time
                    samples += v.pcm.len();
                }
                (first, samples, late)
            });
            for tok in &tokens {
                live.say(tok).await.unwrap();
                if flush_at_sentences && tok.trim_end().ends_with(['.', '!', '?']) {
                    live.flush().await.unwrap();
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await; // ~40 tokens/s, like an LLM
            }
            live.finish().await.unwrap();
            let (first, samples, late) = reader.await.unwrap();
            println!("{name}: first audio {} ms after the first token, {:.1} s of audio, worst gap {:.0} ms", first.unwrap(), samples as f64 / 24_000.0, late.max(0.0));
        }
    }
}
