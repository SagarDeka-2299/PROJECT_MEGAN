//! Text to speech from a [`TtsWire`]: one request (or connection) per
//! sentence, its audio passed on as it arrives.

use std::time::Duration;

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use vesper::trace::{Task, Usage};
use vesper::traits::{audio_tags, tag_guide, SpeechSynth, Voiced};
use vesper_http::Http;
use vesper_link::wire::TtsWire;

use crate::{closed_why, connect, error_in, fill, fill_str, frame, masked, parse, text_at, truthy, unb64, Pcm, Vars};

/// The longest a sentence may take over a socket.
const SENTENCE_WITHIN: Duration = Duration::from_secs(30);

pub struct WireTts {
    spec: TtsWire,
    provider: String,
    base: String,
    model: String,
    key: String,
    vars: Vars,
    rate: u32,
    http: Http,
}

impl WireTts {
    /// `rate`: `tts.sample_rate`, when the spec does not fix one.
    #[allow(clippy::too_many_arguments)] // one per part of the wire it speaks
    pub fn new(provider: &str, base: &str, spec: &TtsWire, key: &str, model: &str, voice: &str, language: &str, rate: u32, speed: f32, http: Http) -> anyhow::Result<Self> {
        spec.check()?;
        anyhow::ensure!(!model.trim().is_empty(), "TTS: model is empty");
        let rate = if spec.sample_rate > 0 { spec.sample_rate } else { rate };
        let vars: Vars = serde_json::json!({ "key": key.trim(), "model": model.trim(), "voice": voice.trim(), "language": language.trim(), "rate": rate, "speed": speed }).as_object().cloned().unwrap_or_default();
        Ok(Self { spec: spec.clone(), provider: provider.into(), base: base.into(), model: model.trim().into(), key: key.trim().into(), vars, rate, http })
    }

    async fn over_http(&self, vars: &Vars, chars: u64, out: &mpsc::Sender<Voiced>) -> anyhow::Result<()> {
        let s = &self.spec;
        let mut call = self.http.call(Task::Tts, &self.provider, &self.base, &self.model, "TTS").post(fill_str(&s.url, vars));
        for (name, value) in &s.headers {
            call = call.header(name, fill_str(value, vars));
        }
        let call = call.json(&fill(s.body.as_ref().unwrap_or(&Value::Null), vars))?.usage(Usage { chars: Some(chars), ..Usage::default() });
        let mut pcm = Pcm::new(s.format == "wav");
        match s.response.as_str() {
            "json" => {
                let v: Value = serde_json::from_slice(&call.send().await?)?;
                if let Some(e) = error_in(&v) {
                    anyhow::bail!("TTS: {e}");
                }
                let audio = text_at(&v, &s.audio).ok_or_else(|| anyhow::anyhow!("TTS: no audio at {}", s.audio))?;
                let _ = out.send(Voiced { pcm: pcm.push(unb64(audio)?), words: Vec::new() }).await;
            }
            "events" => {
                let (mut chunks, mut lines) = (call.stream().await?, Vec::<u8>::new());
                while let Some(chunk) = chunks.next().await {
                    lines.extend(chunk?);
                    while let Some(nl) = lines.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = lines.drain(..=nl).collect();
                        let Some(v) = event(&line) else { continue };
                        if let Some(e) = error_in(&v) {
                            anyhow::bail!("TTS: {e}");
                        }
                        let Some(audio) = text_at(&v, &s.audio) else { continue };
                        let samples = pcm.push(unb64(audio)?);
                        if !samples.is_empty() && out.send(Voiced { pcm: samples, words: Vec::new() }).await.is_err() {
                            return Ok(()); // nobody listens (barge-in)
                        }
                    }
                }
            }
            _ => {
                let mut chunks = call.audio_out(self.rate).stream().await?;
                while let Some(chunk) = chunks.next().await {
                    let samples = pcm.push(chunk?);
                    if !samples.is_empty() && out.send(Voiced { pcm: samples, words: Vec::new() }).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    async fn over_ws(&self, vars: &Vars, out: &mpsc::Sender<Voiced>) -> anyhow::Result<()> {
        let s = &self.spec;
        let msgpack = s.frames == "msgpack";
        let url = fill_str(&s.url, vars);
        let mut trace = self.http.session(Task::Tts, &self.provider, &self.base, &self.model).opened("text/uri-list", masked(&url, &self.key).as_bytes());
        let headers: Vec<(String, String)> = s.headers.iter().map(|(k, v)| (k.clone(), fill_str(v, vars))).collect();
        let speak = async {
            let mut ws = connect(&url, &headers).await?;
            for t in [s.start.as_ref(), s.send.as_ref(), s.end.as_ref()].into_iter().flatten() {
                ws.send(frame(t, vars, None, msgpack)).await?;
            }
            let mut pcm = Pcm::new(s.format == "wav");
            while let Some(msg) = ws.next().await {
                let msg = msg?;
                if let Some(why) = closed_why(&msg) {
                    anyhow::ensure!(why == "closed" || s.done.is_empty(), "TTS: closed: {why}");
                    break;
                }
                let bytes = match (&msg, s.audio.as_str()) {
                    // Binary frames are audio — unless a whole MessagePack map (a message).
                    (tokio_tungstenite::tungstenite::Message::Binary(b), "binary") if !(msgpack && is_map(b)) => Some(b.to_vec()),
                    _ => {
                        let Some(v) = parse(&msg, msgpack) else { continue };
                        trace.message(v.to_string().as_bytes());
                        if let Some(e) = error_in(&v) {
                            anyhow::bail!("TTS: {e}");
                        }
                        let audio = text_at(&v, &s.audio).map(unb64).transpose()?;
                        if truthy(&v, &s.done) {
                            if let Some(a) = audio {
                                let _ = out.send(Voiced { pcm: pcm.push(a), words: Vec::new() }).await;
                            }
                            break;
                        }
                        audio
                    }
                };
                if let Some(b) = bytes {
                    trace.audio_out(&b, self.rate);
                    let samples = pcm.push(b);
                    if !samples.is_empty() && out.send(Voiced { pcm: samples, words: Vec::new() }).await.is_err() {
                        break;
                    }
                }
            }
            let _ = ws.close(None).await;
            anyhow::Ok(())
        };
        let result = tokio::time::timeout(SENTENCE_WITHIN, speak).await.unwrap_or_else(|_| Err(anyhow::anyhow!("TTS: no end within {} s", SENTENCE_WITHIN.as_secs())));
        trace.finish(result.as_ref().map(|_| &[][..]));
        result
    }
}

fn is_map(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    rmpv::decode::read_value(&mut rest).is_ok_and(|v| v.is_map() && rest.is_empty())
}

/// One event-stream line as JSON (`data: {…}` or a bare JSON line).
fn event(line: &[u8]) -> Option<Value> {
    let line = String::from_utf8_lossy(line);
    let line = line.trim();
    let data = line.strip_prefix("data:").unwrap_or(line).trim();
    data.starts_with(['{', '[']).then(|| serde_json::from_str(data).ok()).flatten()
}

#[async_trait]
impl SpeechSynth for WireTts {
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
        // Without a guide of its own the voice reads plain words: no [tags].
        let said = if self.spec.guide.is_empty() { audio_tags(text).0 } else { text.to_string() };
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        if said.is_empty() {
            return Ok(());
        }
        let mut vars = self.vars.clone();
        vars.insert("text".into(), said.clone().into());
        if self.spec.transport == "ws" {
            self.over_ws(&vars, out).await
        } else {
            self.over_http(&vars, said.chars().count() as u64, out).await
        }
    }

    fn sample_rate_hz(&self) -> u32 {
        self.rate
    }

    fn guide(&self) -> String {
        if self.spec.guide.trim().is_empty() { tag_guide(&[]) } else { format!("\n\n{}", self.spec.guide.trim()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn pcm16(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// An event stream with base64 audio in a nested field, as Gemini's.
    #[tokio::test]
    async fn http_events_stream_their_audio() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = server.accept().await.unwrap();
            let mut req = vec![0; 4096];
            let n = s.read(&mut req).await.unwrap();
            let req = String::from_utf8_lossy(&req[..n]).to_string();
            assert!(req.contains("x-key: K") && req.contains(r#""input":"Hello there.""#) && req.contains(r#""rate":24000"#), "{req}");
            let a = crate::b64(&pcm16(&[16384, 16384, 16384]));
            let b = crate::b64(&pcm16(&[-16384]));
            let body = format!("event: x\ndata: {{\"delta\":{{\"data\":\"{}\"}}}}\n\ndata: {{\"other\":1}}\n\ndata: {{\"delta\":{{\"data\":\"{}\"}}}}\n\n", a, b);
            s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        });
        let spec: TtsWire = serde_json::from_value(serde_json::json!({
            "transport": "http", "url": format!("http://{addr}/speak"), "headers": { "x-key": "{key}" },
            "body": { "input": "{text}", "voice": "{voice}", "rate": "{rate}" }, "response": "events", "audio": "/delta/data", "sample_rate": 24000,
        })).unwrap();
        let tts = WireTts::new("test", "http://test", &spec, "K", "m", "Kore", "", 16_000, 1.0, Http::untraced().unwrap()).unwrap();
        assert_eq!(tts.sample_rate_hz(), 24_000);
        assert_eq!(tts.synthesize("[happy] Hello   there.").await.unwrap(), vec![0.5, 0.5, 0.5, -0.5]);
    }

    /// Binary audio frames until a `done` message, over MessagePack.
    #[tokio::test]
    async fn ws_msgpack_streams_binary_audio_until_done() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio_tungstenite::tungstenite::Message;
            let (socket, _) = server.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let Some(Ok(Message::Binary(b))) = ws.next().await else { panic!() };
            let v = crate::parse(&Message::Binary(b), true).unwrap();
            assert_eq!(v, serde_json::json!({ "text": "Hi.", "voice": "v1" }));
            ws.send(Message::binary(pcm16(&[16384]))).await.unwrap();
            let mut done = Vec::new();
            rmpv::encode::write_value(&mut done, &rmpv::Value::Map(vec![("event".into(), "finish".into())])).unwrap();
            ws.send(Message::binary(done)).await.unwrap();
        });
        let spec: TtsWire = serde_json::from_value(serde_json::json!({ "transport": "ws", "url": format!("ws://{addr}/"), "frames": "msgpack", "send": { "text": "{text}", "voice": "{voice}" }, "audio": "binary", "done": "/event" })).unwrap();
        let tts = WireTts::new("test", "http://test", &spec, "", "m", "v1", "", 16_000, 1.0, Http::untraced().unwrap()).unwrap();
        assert_eq!(tts.synthesize("Hi.").await.unwrap(), vec![0.5]);
    }
}
