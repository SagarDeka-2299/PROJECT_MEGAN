//! Speech to text from an [`SttWire`].
//!
//! `ws`: one connection per call, opened when the call starts. The user's
//! audio streams as it is captured; when they stop, `end` is sent and the
//! finished text is collected (until `done`, or `settle_ms` of quiet). A
//! segment whose connection broke is sent again on the next one, whole.
//! Between utterances the connection is renewed before the provider's
//! session limit (`session_s`).
//!
//! `http`: one request per utterance.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use vesper::audio::{f32_to_i16_bytes, rms, wav};
use vesper::error::transient;
use vesper::trace::Task;
use vesper::traits::SpeechDecoder;
use vesper_http::{Http, Session};
use vesper_link::wire::SttWire;

use crate::{b64, closed_why, connect, error_in, fill, fill_str, frame, masked, parse, text_at, truthy, Vars};

/// How long a new connection may take (its audio waits meanwhile).
const CONNECT_WITHIN: Duration = Duration::from_secs(10);

pub struct WireStt {
    spec: Arc<SttWire>,
    provider: String,
    base: String,
    model: String,
    key: String,
    vars: Vars,
    rate: u32,
    http: Http,
    live: Option<Live>,
}

/// The call's stream (a background task owns the socket).
struct Live {
    cmd: mpsc::UnboundedSender<Cmd>,
    /// The connection that is up (0: none right now).
    conn: Arc<AtomicU64>,
    /// The connection being made, or the next one.
    attempt: Arc<AtomicU64>,
    /// The connection the current segment's audio went to (0: none yet).
    seg_conn: AtomicU64,
    finalizing: tokio::sync::Mutex<()>,
    /// The segment's audio as streamed (for its trace).
    fed: std::sync::Mutex<Vec<u8>>,
    hearing: watch::Receiver<String>,
}

type Reply = oneshot::Sender<(String, Vec<String>)>;

enum Cmd {
    /// Audio for connection `.0` (dropped by any other).
    Audio(u64, Vec<u8>),
    /// The utterance is over: its text (and the raw messages) to `Some(reply)`.
    End(Option<Reply>),
    /// Stop waiting for every pending utterance.
    Forget,
}

impl WireStt {
    /// `provider`/`base`: for traces. `language`: as set (`as-IN`, `en,hi`, or
    /// empty: detect). `rate`: the pipeline's audio rate. Inside a Tokio
    /// runtime a `ws` model connects right away.
    #[allow(clippy::too_many_arguments)] // one per part of the wire it speaks
    pub fn new(provider: &str, base: &str, spec: &SttWire, key: &str, model: &str, language: &str, rate: u32, http: Http) -> anyhow::Result<Self> {
        spec.check()?;
        anyhow::ensure!(!model.trim().is_empty(), "STT: model is empty");
        let languages: Vec<&str> = language.split(',').map(str::trim).filter(|l| !l.is_empty()).collect();
        let vars: Vars = serde_json::json!({ "key": key.trim(), "model": model.trim(), "language": language.trim(), "languages": languages, "rate": rate }).as_object().cloned().unwrap_or_default();
        let spec = Arc::new(spec.clone());
        let live = (spec.transport == "ws").then(|| tokio::runtime::Handle::try_current().ok()).flatten().map(|rt| {
            let (cmd, rx) = mpsc::unbounded_channel();
            let (conn, attempt) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(1)));
            let (heard, hearing) = watch::channel(String::new());
            rt.spawn(live_task(spec.clone(), vars.clone(), rate, rx, conn.clone(), attempt.clone(), heard));
            Live { cmd, conn, attempt, seg_conn: AtomicU64::new(0), finalizing: Default::default(), fed: Default::default(), hearing }
        });
        Ok(Self { spec, provider: provider.into(), base: base.into(), model: model.trim().into(), key: key.trim().into(), vars, rate, http, live })
    }

    fn session(&self, audio: &[u8]) -> Session {
        let url = masked(&fill_str(&self.spec.url, &self.vars), &self.key);
        let mut s = self.http.session(Task::Stt, &self.provider, &self.base, &self.model).opened("text/uri-list", url.as_bytes());
        s.audio_in(audio, self.rate);
        s
    }

    /// One request with the whole utterance.
    async fn request(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        if rms(pcm) < 0.005 {
            return Ok(None);
        }
        let mut call = self.http.call(Task::Stt, &self.provider, &self.base, &self.model, "STT").post(fill_str(&self.spec.url, &self.vars));
        for (name, value) in &self.spec.headers {
            call = call.header(name, fill_str(value, &self.vars));
        }
        let pcm16 = f32_to_i16_bytes(pcm);
        call = match self.spec.body.as_ref() {
            Some(Value::String(s)) if s == "wav" => call.audio_upload("audio/wav", wav(pcm, self.rate), &pcm16, self.rate),
            Some(Value::String(s)) if s == "pcm" => call.audio_upload("audio/pcm", pcm16.clone(), &pcm16, self.rate),
            body => {
                let mut vars = self.vars.clone();
                vars.insert("audio".into(), b64(&pcm16).into());
                vars.insert("wav".into(), b64(&wav(pcm, self.rate)).into());
                call.json(&fill(body.unwrap_or(&Value::Null), &vars))?
            }
        };
        let raw = call.send().await?;
        let v: Value = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("STT: bad response: {e}")))?;
        if let Some(e) = error_in(&v) {
            anyhow::bail!("STT: {e}");
        }
        Ok(text_at(&v, &self.spec.text).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string))
    }

    async fn finish(&self, live: &Live, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        let _turn = live.finalizing.lock().await;
        let (seg, now, pending) = (live.seg_conn.load(Ordering::Relaxed), live.conn.load(Ordering::Relaxed), live.attempt.load(Ordering::Relaxed));
        // Never streamed, or streamed to a connection that is gone: send it whole.
        if seg == 0 || (seg != now && seg != pending) {
            if rms(pcm) < 0.005 {
                live.seg_conn.store(0, Ordering::Relaxed);
                return Ok(None);
            }
            live.seg_conn.store(0, Ordering::Relaxed);
            live.fed.lock().unwrap_or_else(|p| p.into_inner()).clear();
            self.feed(pcm);
        }
        let seg = live.seg_conn.swap(0, Ordering::Relaxed);
        let session = self.session(&std::mem::take(&mut *live.fed.lock().unwrap_or_else(|p| p.into_inner())));
        let (tx, rx) = oneshot::channel();
        live.cmd.send(Cmd::End(Some(tx))).map_err(|_| anyhow::anyhow!("STT: the stream is gone"))?;
        let within = Duration::from_millis(u64::from(self.spec.finalize_ms.max(1_000)) + 500) + if seg == live.conn.load(Ordering::Relaxed) { Duration::ZERO } else { CONNECT_WITHIN };
        match tokio::time::timeout(within, rx).await {
            Ok(Ok((text, raw))) => {
                let mut session = session;
                for msg in &raw {
                    session.message(msg.as_bytes());
                }
                session.finish(Ok(text.as_bytes()));
                let text = text.trim();
                Ok((!text.is_empty()).then(|| text.to_string()))
            }
            Ok(Err(_)) => {
                let e = transient(anyhow::anyhow!("STT: the stream broke before the text came"));
                session.finish(Err(&e));
                Err(e)
            }
            Err(_) => {
                let _ = live.cmd.send(Cmd::Forget);
                let e = transient(anyhow::anyhow!("STT: no text within {} s", within.as_secs()));
                session.finish(Err(&e));
                Err(e)
            }
        }
    }
}

#[async_trait]
impl SpeechDecoder for WireStt {
    async fn transcribe(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        match &self.live {
            Some(live) => self.finish(live, pcm).await,
            None if self.spec.transport == "http" => self.request(pcm).await,
            None => anyhow::bail!("STT: a live model needs a running call"),
        }
    }

    fn feed(&self, pcm: &[f32]) {
        let Some(live) = &self.live else { return };
        let now = live.conn.load(Ordering::Relaxed);
        let pending = if now == 0 { live.attempt.load(Ordering::Relaxed) } else { now };
        let seg = match live.seg_conn.load(Ordering::Relaxed) {
            0 => {
                live.seg_conn.store(pending, Ordering::Relaxed);
                pending
            }
            seg => seg,
        };
        if seg == pending {
            let bytes = f32_to_i16_bytes(pcm);
            if self.http.records() {
                live.fed.lock().unwrap_or_else(|p| p.into_inner()).extend_from_slice(&bytes);
            }
            let _ = live.cmd.send(Cmd::Audio(seg, bytes));
        }
    }

    fn discard(&self) {
        if let Some(live) = &self.live {
            if live.seg_conn.swap(0, Ordering::Relaxed) != 0 {
                let _ = live.cmd.send(Cmd::End(None));
                drop(self.session(&std::mem::take(&mut *live.fed.lock().unwrap_or_else(|p| p.into_inner()))));
            }
        }
    }

    fn hearing(&self) -> Option<watch::Receiver<String>> {
        self.live.as_ref().map(|l| l.hearing.clone())
    }
}

/// Connect, send `start`, wait for `ready`.
async fn open(spec: &SttWire, vars: &Vars) -> anyhow::Result<crate::Socket> {
    let headers: Vec<(String, String)> = spec.headers.iter().map(|(k, v)| (k.clone(), fill_str(v, vars))).collect();
    let mut ws = connect(&fill_str(&spec.url, vars), &headers).await?;
    let msgpack = spec.frames == "msgpack";
    if let Some(start) = &spec.start {
        ws.send(frame(start, vars, None, msgpack)).await?;
    }
    if spec.ready.is_empty() {
        return Ok(ws);
    }
    let ready = async {
        while let Some(msg) = ws.next().await {
            let msg = msg?;
            if let Some(why) = closed_why(&msg) {
                anyhow::bail!("closed: {why}");
            }
            let Some(v) = parse(&msg, msgpack) else { continue };
            if let Some(e) = error_in(&v) {
                anyhow::bail!("{e}");
            }
            if truthy(&v, &spec.ready) {
                return Ok(());
            }
        }
        anyhow::bail!("closed before it was ready")
    };
    tokio::time::timeout(CONNECT_WITHIN, ready).await.map_err(|_| anyhow::anyhow!("not ready within {} s", CONNECT_WITHIN.as_secs()))??;
    Ok(ws)
}

/// What one connection has heard since the last utterance was answered.
#[derive(Default)]
struct Heard {
    finals: Vec<String>,
    /// Words not finished yet.
    half: String,
    raw: Vec<String>,
}

impl Heard {
    fn shown(&self) -> String {
        self.finals.iter().map(String::as_str).chain([self.half.as_str()]).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
    }
}

/// Own the socket for the call: connect (and reconnect), stream, end
/// utterances, renew it before the session limit. Ends with the backend.
async fn live_task(spec: Arc<SttWire>, vars: Vars, rate: u32, mut rx: mpsc::UnboundedReceiver<Cmd>, conn: Arc<AtomicU64>, attempt: Arc<AtomicU64>, heard: watch::Sender<String>) {
    let msgpack = spec.frames == "msgpack";
    let chunk = (rate as usize * spec.chunk_ms as usize / 1000) * 2;
    let settle = Duration::from_millis(u64::from(if spec.settle_ms == 0 { 300 } else { spec.settle_ms }));
    let finalize = Duration::from_millis(u64::from(spec.finalize_ms.max(1_000)));
    let session = (spec.session_s > 0).then(|| Duration::from_secs(u64::from(spec.session_s)));
    let keepalive = Duration::from_secs(u64::from(spec.keepalive_s.max(1)));
    let show = |h: &Heard| heard.send_if_modified(|s| (*s != h.shown()).then(|| *s = h.shown()).is_some());
    loop {
        let ws = match open(&spec, &vars).await {
            Ok(ws) => ws,
            Err(e) => {
                warn!(target: "vesper-wire", "STT stream: {e:#}");
                attempt.fetch_add(1, Ordering::Relaxed);
                if !drain_for(&mut rx, Duration::from_secs(2)).await {
                    return;
                }
                continue;
            }
        };
        let me = attempt.load(Ordering::Relaxed);
        conn.store(me, Ordering::Relaxed);
        info!(target: "vesper-wire", "🎙️ STT stream open");
        let opened = Instant::now();
        let (mut tx, mut incoming) = ws.split();
        let (mut h, mut buf) = (Heard::default(), Vec::<u8>::new());
        let mut waiting: VecDeque<(Option<Reply>, Instant)> = VecDeque::new();
        let (mut last_msg, mut last_audio) = (Instant::now(), Instant::now());
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        let mut keep = tokio::time::interval(keepalive);
        let answer = |h: &mut Heard, waiting: &mut VecDeque<(Option<Reply>, Instant)>| {
            let text = h.shown();
            let raw = std::mem::take(&mut h.raw);
            *h = Heard::default();
            heard.send_if_modified(|s| !std::mem::take(s).is_empty());
            if let Some((Some(reply), _)) = waiting.pop_front() {
                let _ = reply.send((text, raw));
            }
        };
        let closed = loop {
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Audio(to, bytes)) if to == me => {
                        last_audio = Instant::now();
                        buf.extend(bytes);
                        if buf.len() >= chunk && tx.send(audio(&spec, &vars, &std::mem::take(&mut buf), msgpack)).await.is_err() { break false }
                    }
                    Some(Cmd::Audio(..)) => {}
                    Some(Cmd::End(reply)) => {
                        if !buf.is_empty() && tx.send(audio(&spec, &vars, &std::mem::take(&mut buf), msgpack)).await.is_err() { break false }
                        if let Some(end) = &spec.end {
                            if tx.send(frame(end, &vars, None, msgpack)).await.is_err() { break false }
                        }
                        waiting.push_back((reply, Instant::now()));
                    }
                    Some(Cmd::Forget) => {
                        waiting.clear();
                        h = Heard::default();
                    }
                    None => {
                        if let Some(stop) = &spec.stop {
                            let _ = tx.send(frame(stop, &vars, None, msgpack)).await;
                        }
                        let _ = tx.close().await;
                        break true;
                    }
                },
                msg = incoming.next() => match msg {
                    Some(Ok(msg)) => {
                        if let Some(why) = closed_why(&msg) {
                            warn!(target: "vesper-wire", "STT stream {why}");
                            break false;
                        }
                        let Some(v) = parse(&msg, msgpack) else { continue };
                        last_msg = Instant::now();
                        h.raw.push(v.to_string());
                        if let Some(e) = error_in(&v) {
                            warn!(target: "vesper-wire", "STT stream: {e}");
                        }
                        if let Some(t) = text_at(&v, &spec.interim) {
                            h.half = t.trim().to_string();
                        }
                        if let Some(t) = text_at(&v, &spec.text) {
                            if !t.trim().is_empty() {
                                h.finals.push(t.trim().to_string());
                            }
                            h.half.clear();
                        }
                        show(&h);
                        if truthy(&v, &spec.done) && !waiting.is_empty() {
                            answer(&mut h, &mut waiting);
                        }
                    }
                    Some(Err(e)) => {
                        warn!(target: "vesper-wire", "STT stream: {e}");
                        break false;
                    }
                    None => break false,
                },
                _ = tick.tick() => {
                    if let Some((_, since)) = waiting.front() {
                        let quiet = Instant::now() - last_msg.max(*since);
                        if (spec.done.is_empty() && h.half.is_empty() && quiet >= settle) || since.elapsed() >= finalize {
                            answer(&mut h, &mut waiting);
                        }
                    } else if session.is_some_and(|s| opened.elapsed() >= s) && last_audio.elapsed() >= Duration::from_secs(1) {
                        info!(target: "vesper-wire", "🎙️ STT stream renewed (session limit)");
                        if let Some(stop) = &spec.stop {
                            let _ = tx.send(frame(stop, &vars, None, msgpack)).await;
                        }
                        let _ = tx.close().await;
                        break false;
                    }
                }
                _ = keep.tick(), if spec.keepalive.is_some() => {
                    if let Some(k) = &spec.keepalive {
                        if tx.send(frame(k, &vars, None, msgpack)).await.is_err() { break false }
                    }
                }
            }
        };
        conn.store(0, Ordering::Relaxed);
        attempt.fetch_add(1, Ordering::Relaxed);
        if closed {
            return;
        }
    }
}

fn audio(spec: &SttWire, vars: &Vars, bytes: &[u8], msgpack: bool) -> Message {
    match spec.audio.as_ref() {
        Some(Value::String(s)) if s == "binary" => Message::binary(bytes.to_vec()),
        Some(t) => frame(t, vars, Some(bytes), msgpack),
        None => Message::binary(bytes.to_vec()),
    }
}

/// While disconnected: drop commands for `wait`. `false` once the backend is gone.
async fn drain_for(rx: &mut mpsc::UnboundedReceiver<Cmd>, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    loop {
        match tokio::time::timeout_at(until, rx.recv()).await {
            Ok(Some(_)) => {}
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A provider in the image of Gemini's: setup, then ready; JSON audio;
    /// interim words, then the finished text after `end`.
    #[tokio::test]
    async fn a_ws_model_streams_and_returns_the_finished_text() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let got = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let seen = got.clone();
        tokio::spawn(async move {
            let (socket, _) = server.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                seen.lock().unwrap().push(v.clone());
                if v.get("setup").is_some() {
                    ws.send(Message::binary(br#"{"setupComplete":{}}"#.to_vec())).await.unwrap();
                } else if v.pointer("/in/audio").is_some() {
                    ws.send(Message::text(r#"{"sc":{"interim":{"text":"hello"}}}"#)).await.unwrap();
                } else if v.pointer("/in/end").is_some() {
                    ws.send(Message::text(r#"{"sc":{"final":{"text":"hello there"}}}"#)).await.unwrap();
                }
            }
        });
        let spec: SttWire = serde_json::from_value(serde_json::json!({
            "transport": "ws", "url": format!("ws://{addr}/x?key={{key}}"),
            "start": { "setup": { "model": "models/{model}", "codes": "{languages}" } }, "ready": "/setupComplete",
            "audio": { "in": { "audio": "{audio}", "mime": "audio/pcm;rate={rate}" } }, "chunk_ms": 50,
            "end": { "in": { "end": true } }, "interim": "/sc/interim/text", "text": "/sc/final/text", "settle_ms": 150,
        })).unwrap();
        let stt = WireStt::new("test", "http://test", &spec, "K", "m-live", "as-IN", 16_000, Http::untraced().unwrap()).unwrap();
        let tone: Vec<f32> = (0..3_200).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        for piece in tone.chunks(480) {
            stt.feed(piece);
        }
        let mut hearing = stt.hearing().unwrap();
        let text = stt.transcribe(&tone).await.unwrap();
        assert_eq!(text.as_deref(), Some("hello there"));
        assert_eq!(hearing.borrow_and_update().as_str(), "");
        let got = got.lock().unwrap();
        assert_eq!(got[0], serde_json::json!({ "setup": { "model": "models/m-live", "codes": ["as-IN"] } }));
        let audio: Vec<&Value> = got.iter().filter(|v| v.pointer("/in/audio").is_some()).collect();
        assert_eq!(audio.len(), 4, "60 ms pieces, sent once 50 ms gathered, the rest at the end");
        assert_eq!(audio[0].pointer("/in/mime").unwrap(), "audio/pcm;rate=16000");
    }

    /// Never fed (as in a model check): `transcribe` streams the clip itself.
    #[tokio::test]
    async fn an_unfed_utterance_is_sent_whole() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let (socket, _) = server.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let mut bytes = 0;
            while let Some(Ok(m)) = ws.next().await {
                match m {
                    Message::Binary(b) => bytes += b.len(),
                    Message::Text(_) => ws.send(Message::text(format!(r#"{{"t":"{bytes} bytes","done":true}}"#))).await.unwrap(),
                    _ => {}
                }
            }
        });
        let spec: SttWire = serde_json::from_value(serde_json::json!({ "transport": "ws", "url": format!("ws://{addr}/"), "audio": "binary", "end": { "end": 1 }, "text": "/t", "done": "/done" })).unwrap();
        let stt = WireStt::new("test", "http://test", &spec, "", "m", "", 16_000, Http::untraced().unwrap()).unwrap();
        let tone: Vec<f32> = (0..1_600).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        assert_eq!(stt.transcribe(&tone).await.unwrap().as_deref(), Some("3200 bytes"));
    }
}
