//! # `vesper-wire` — speech models by config alone
//!
//! Runs the `[[providers.<name>.stt]]` / `[[providers.<name>.tts]]` tables
//! ([`vesper_link::wire`]): [`WireStt`] and [`WireTts`] speak any provider over
//! WebSocket or HTTP, with JSON or MessagePack, from templates and JSON
//! pointers — so a new speech provider is a config change, not code.

use base64::Engine;
use serde_json::{Map, Value};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use vesper::audio::i16_bytes_to_f32;

mod stt;
mod tts;

pub use stt::WireStt;
pub use tts::WireTts;

/// Template values by name.
pub type Vars = Map<String, Value>;

pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn unb64(text: &str) -> anyhow::Result<Vec<u8>> {
    Ok(base64::engine::general_purpose::STANDARD.decode(text.trim())?)
}

/// `template` with its `{names}` filled: a string that is exactly `{name}`
/// becomes the value itself.
pub fn fill(template: &Value, vars: &Vars) -> Value {
    match template {
        Value::String(s) => whole(s).and_then(|n| vars.get(n)).cloned().unwrap_or_else(|| Value::String(fill_str(s, vars))),
        Value::Array(a) => Value::Array(a.iter().map(|x| fill(x, vars)).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), fill(v, vars))).collect()),
        v => v.clone(),
    }
}

/// `{name}` if `s` is exactly one.
fn whole(s: &str) -> Option<&str> {
    s.strip_prefix('{')?.strip_suffix('}').filter(|n| !n.contains(['{', '}']))
}

/// `s` with each known `{name}` replaced by its value's text.
pub fn fill_str(s: &str, vars: &Vars) -> String {
    let (mut out, mut rest) = (String::with_capacity(s.len()), s);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}').map(|close| (&after[..close], close)).filter(|(name, _)| vars.contains_key(*name)) {
            Some((name, close)) => {
                out.push_str(&match &vars[name] {
                    Value::String(s) => s.clone(),
                    v => v.to_string(),
                });
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One frame of `template`; `audio` fills `{audio}` (base64 in JSON, raw
/// bytes in MessagePack).
pub(crate) fn frame(template: &Value, vars: &Vars, audio: Option<&[u8]>, msgpack: bool) -> Message {
    if msgpack {
        let mut buf = Vec::new();
        let _ = rmpv::encode::write_value(&mut buf, &to_msgpack(template, vars, audio));
        return Message::binary(buf);
    }
    match audio {
        Some(a) => {
            let mut vars = vars.clone();
            vars.insert("audio".into(), b64(a).into());
            Message::text(fill(template, &vars).to_string())
        }
        None => Message::text(fill(template, vars).to_string()),
    }
}

fn to_msgpack(t: &Value, vars: &Vars, audio: Option<&[u8]>) -> rmpv::Value {
    use rmpv::Value as M;
    match t {
        Value::String(s) if s == "{audio}" && audio.is_some() => M::Binary(audio.unwrap_or_default().to_vec()),
        Value::String(_) => json_to_msgpack(&fill(t, vars)),
        Value::Array(a) => M::Array(a.iter().map(|x| to_msgpack(x, vars, audio)).collect()),
        Value::Object(o) => M::Map(o.iter().map(|(k, v)| (M::from(k.as_str()), to_msgpack(v, vars, audio))).collect()),
        v => json_to_msgpack(v),
    }
}

fn json_to_msgpack(v: &Value) -> rmpv::Value {
    use rmpv::Value as M;
    match v {
        Value::Null => M::Nil,
        Value::Bool(b) => M::from(*b),
        Value::Number(n) => n.as_u64().map(M::from).or_else(|| n.as_i64().map(M::from)).unwrap_or_else(|| M::from(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => M::from(s.as_str()),
        Value::Array(a) => M::Array(a.iter().map(json_to_msgpack).collect()),
        Value::Object(o) => M::Map(o.iter().map(|(k, v)| (M::from(k.as_str()), json_to_msgpack(v))).collect()),
    }
}

/// MessagePack as JSON (bytes become base64, so pointers find them alike).
fn msgpack_to_json(v: &rmpv::Value) -> Value {
    use rmpv::Value as M;
    match v {
        M::Nil | M::Ext(..) => Value::Null,
        M::Boolean(b) => (*b).into(),
        M::Integer(i) => i.as_u64().map(Value::from).or_else(|| i.as_i64().map(Value::from)).unwrap_or(Value::Null),
        M::F32(f) => (*f as f64).into(),
        M::F64(f) => (*f).into(),
        M::String(s) => s.as_str().unwrap_or_default().into(),
        M::Binary(b) => b64(b).into(),
        M::Array(a) => a.iter().map(msgpack_to_json).collect(),
        M::Map(m) => Value::Object(m.iter().map(|(k, v)| (k.as_str().map(str::to_string).unwrap_or_else(|| k.to_string()), msgpack_to_json(v))).collect()),
    }
}

/// A received frame as JSON (text, JSON in a binary frame, or MessagePack).
pub(crate) fn parse(msg: &Message, msgpack: bool) -> Option<Value> {
    match msg {
        Message::Text(t) => serde_json::from_str(t).ok(),
        Message::Binary(b) if msgpack => rmpv::decode::read_value(&mut &b[..]).ok().map(|v| msgpack_to_json(&v)),
        Message::Binary(b) => serde_json::from_slice(b).ok(),
        _ => None,
    }
}

/// The text at `pointer` (empty pointer: none).
pub(crate) fn text_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    (!pointer.is_empty()).then(|| v.pointer(pointer)?.as_str()).flatten()
}

/// Something other than `false` / `null` is at `pointer`.
pub(crate) fn truthy(v: &Value, pointer: &str) -> bool {
    !pointer.is_empty() && v.pointer(pointer).is_some_and(|x| !matches!(x, Value::Null | Value::Bool(false)))
}

/// An error the provider reports in a message, if any.
pub(crate) fn error_in(v: &Value) -> Option<String> {
    let e = v.get("error")?;
    Some(["/message", "/error/message"].iter().find_map(|p| e.pointer(p)?.as_str().map(str::to_string)).unwrap_or_else(|| e.to_string()))
}

pub(crate) type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(crate) async fn connect(url: &str, headers: &[(String, String)]) -> anyhow::Result<Socket> {
    let mut req = url.into_client_request()?;
    for (name, value) in headers {
        req.headers_mut().insert(tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())?, value.parse()?);
    }
    Ok(tokio_tungstenite::connect_async(req).await.map_err(|e| vesper::error::transient(anyhow::anyhow!("{e}")))?.0)
}

/// Why a socket was closed, as its close frame says.
pub(crate) fn closed_why(msg: &Message) -> Option<String> {
    match msg {
        Message::Close(Some(f)) if !f.reason.is_empty() => Some(f.reason.to_string()),
        Message::Close(_) => Some("closed".into()),
        _ => None,
    }
}

/// Audio bytes in, samples out: 16-bit little-endian, after a WAV header
/// when `wav`; a byte split between two pieces waits for the next.
#[derive(Default)]
pub(crate) struct Pcm {
    wav: bool,
    head: Vec<u8>,
    odd: Option<u8>,
}

impl Pcm {
    pub(crate) fn new(wav: bool) -> Self {
        Self { wav, ..Self::default() }
    }

    pub(crate) fn push(&mut self, mut bytes: Vec<u8>) -> Vec<f32> {
        if self.wav {
            self.head.extend(bytes);
            match self.head.windows(4).position(|w| w == b"data") {
                Some(at) if self.head.len() >= at + 8 => {
                    bytes = self.head.split_off(at + 8);
                    self.wav = false;
                }
                _ => return Vec::new(),
            }
        }
        let mut all: Vec<u8> = self.odd.take().into_iter().collect();
        all.extend(bytes);
        if all.len() % 2 == 1 {
            self.odd = all.pop();
        }
        i16_bytes_to_f32(&all)
    }
}

/// `url` as recorded: the key hidden.
pub(crate) fn masked(url: &str, key: &str) -> String {
    if key.is_empty() { url.to_string() } else { url.replace(key, "***") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn vars() -> Vars {
        json!({ "model": "m1", "rate": 16000, "languages": ["as-IN"], "text": "say \"hi\"" }).as_object().cloned().unwrap()
    }

    #[test]
    fn templates_take_values_whole_or_in_text() {
        let t = json!({ "model": "models/{model}", "rate": "{rate}", "codes": "{languages}", "mime": "audio/pcm;rate={rate}", "input": "{text}", "keep": "{unknown} {", "n": 3 });
        assert_eq!(fill(&t, &vars()), json!({ "model": "models/m1", "rate": 16000, "codes": ["as-IN"], "mime": "audio/pcm;rate=16000", "input": "say \"hi\"", "keep": "{unknown} {", "n": 3 }));
    }

    #[test]
    fn msgpack_frames_carry_raw_audio_and_read_back_as_json() {
        let m = frame(&json!({ "audio": "{audio}", "model": "{model}" }), &vars(), Some(&[1, 2, 3]), true);
        let back = parse(&m, true).unwrap();
        assert_eq!(back, json!({ "audio": b64(&[1, 2, 3]), "model": "m1" }));
        let j = frame(&json!({ "a": { "data": "{audio}" } }), &vars(), Some(&[1, 2, 3]), false);
        assert_eq!(parse(&j, false).unwrap(), json!({ "a": { "data": "AQID" } }));
    }

    #[test]
    fn pcm_skips_a_wav_header_and_joins_split_samples() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend([0u8; 20]);
        wav.extend(b"data\x04\0\0\0");
        let mut p = Pcm::new(true);
        assert!(p.push(wav[..10].to_vec()).is_empty());
        let mut rest = wav[10..].to_vec();
        rest.extend([0, 64, 0]);
        assert_eq!(p.push(rest), vec![0.5]);
        assert_eq!(p.push(vec![192]).len(), 1);
    }

    #[test]
    fn pointers_find_text_and_flags() {
        let v = json!({ "a": { "t": "hi", "done": true, "no": false } });
        assert_eq!(text_at(&v, "/a/t"), Some("hi"));
        assert!(text_at(&v, "").is_none());
        assert!(truthy(&v, "/a/done") && !truthy(&v, "/a/no") && !truthy(&v, "/a/missing"));
        assert_eq!(error_in(&json!({ "error": { "message": "bad key" } })).as_deref(), Some("bad key"));
    }
}
