//! # `deepgram` — Deepgram STT, streaming
//!
//! [`DeepgramStt`] (`SpeechDecoder`) keeps one **live** connection per call
//! (`wss://…/listen`, opened when the call starts): Pulse
//! [feeds](SpeechDecoder::feed) it the user's audio as it is captured, and
//! `transcribe` only sends `Finalize` and collects the final results — so a
//! transcript is ready ~0.3 s after the user stops, not after an upload.
//!
//! If the live connection is down or slow, `transcribe` falls back to the
//! pre-recorded API with the segment's audio (`POST /listen`), so an
//! utterance is never lost; the connection is re-established in the
//! background. Errors follow the other backends: network, 408/429/5xx are
//! transient.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use vesper::audio::{f32_to_i16_bytes, rms, wav};
use vesper::error::transient;
use vesper::trace::Task;
use vesper_http::{Http, Session};
use vesper::traits::{Link, SpeechDecoder};

pub const BASE_URL: &str = "https://api.deepgram.com/v1";

/// Deepgram closes an idle stream after ~10 s without audio or a KeepAlive.
const KEEPALIVE: Duration = Duration::from_secs(4);

pub struct DeepgramStt {
    base: String,
    model: String,
    batch_url: String,
    /// The live stream's URL (for the trace; the key goes in a header).
    live_url: String,
    api_key: String,
    sample_rate: u32,
    live: Option<Live>,
    /// The transport every call goes through (it records them).
    http: Http,
}

/// The call's live stream (a background task owns the socket).
struct Live {
    cmd: mpsc::UnboundedSender<Cmd>,
    /// Live connection number (0 = not connected right now).
    conn: Arc<AtomicU64>,
    /// Number of the connection being attempted / next to be made. Audio for
    /// it queues while it connects and goes out once it is up (dropped if it fails).
    attempt: Arc<AtomicU64>,
    /// The connection the current segment's audio went to (0 = none yet).
    /// A segment finishes live only on the connection it started on —
    /// otherwise its start is missing and it goes to the pre-recorded API.
    seg_conn: AtomicU64,
    /// Serialises finalize requests, so answers pair with their segments.
    finalizing: tokio::sync::Mutex<()>,
    /// The current segment's audio exactly as streamed (for its trace).
    fed: std::sync::Mutex<Vec<u8>>,
    /// What the live stream has heard of the current segment so far.
    hearing: watch::Receiver<String>,
    /// What happens to the connection, until taken (see `links`).
    links: std::sync::Mutex<Option<mpsc::UnboundedReceiver<Link>>>,
}

impl Live {
    fn live_conn(&self) -> u64 {
        self.conn.load(Ordering::Relaxed)
    }
}

enum Cmd {
    Audio(Vec<u8>),
    /// Send Finalize; the finals up to it (and every raw message received for
    /// them) go to `Some(reply)`, or are dropped.
    Finalize(Option<oneshot::Sender<(String, Vec<String>)>>),
}

impl DeepgramStt {
    /// `model`: e.g. `nova-3`; `language`: e.g. `en` (empty = detect);
    /// `sample_rate`: the rate of the audio the pipeline hands over. Inside a
    /// Tokio runtime this opens the live stream right away.
    pub fn new(base_url: &str, api_key: &str, model: &str, language: &str, sample_rate: u32, http: Http) -> anyhow::Result<Self> {
        anyhow::ensure!(!api_key.trim().is_empty(), "STT: Deepgram needs an api_key");
        anyhow::ensure!(!model.trim().is_empty(), "STT: model is empty");
        let base = if base_url.trim().is_empty() { BASE_URL } else { base_url.trim_end_matches('/') };
        let (model, language) = (model.trim(), language.trim());
        let lang = if language.is_empty() { "detect_language=true".to_string() } else { format!("language={language}") };
        let batch_url = format!("{base}/listen?model={model}&{lang}&smart_format=true");
        let live_url = {
            let lang = if language.is_empty() { "language=multi".to_string() } else { format!("language={language}") };
            format!(
                "{}/listen?model={model}&{lang}&smart_format=true&interim_results=true&encoding=linear16&sample_rate={sample_rate}&channels=1",
                base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1)
            )
        };
        let live = tokio::runtime::Handle::try_current().ok().map(|rt| {
            let url = live_url.clone();
            let (cmd, rx) = mpsc::unbounded_channel();
            let (conn, attempt) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(1)));
            let (heard, hearing) = watch::channel(String::new());
            let (link_tx, links) = mpsc::unbounded_channel();
            rt.spawn(live_task(url, api_key.trim().to_string(), rx, conn.clone(), attempt.clone(), heard, link_tx));
            Live { cmd, conn, attempt, seg_conn: AtomicU64::new(0), finalizing: tokio::sync::Mutex::new(()), fed: Default::default(), hearing, links: std::sync::Mutex::new(Some(links)) }
        });
        Ok(Self { base: base.to_string(), model: model.to_string(), batch_url, live_url, api_key: api_key.trim().into(), sample_rate, live, http })
    }

    /// A live utterance's exchange, as the transport records it.
    fn session(&self, audio: Vec<u8>) -> Session {
        let mut s = self.http.session(Task::Stt, "deepgram", &self.base, &self.model).opened("text/uri-list", self.live_url.as_bytes());
        s.audio_in(&audio, self.sample_rate);
        s
    }

    /// The pre-recorded API: one request with the whole segment.
    async fn batch(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        if rms(pcm) < 0.005 {
            return Ok(None);
        }
        let raw = self
            .http
            .call(Task::Stt, "deepgram", &self.base, &self.model, "STT")
            .post(&self.batch_url)
            .header("authorization", format!("Token {}", self.api_key))
            .audio_upload("audio/wav", wav(pcm, self.sample_rate), &f32_to_i16_bytes(pcm), self.sample_rate)
            .send()
            .await?;
        Ok(transcript(serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("STT: bad response: {e}")))?))
    }

    /// The live finals for everything fed since the last finalize, or `None`
    /// if the stream could not answer in time.
    async fn finalize(&self, live: &Live) -> Option<String> {
        let _turn = live.finalizing.lock().await;
        let seg = live.seg_conn.swap(0, Ordering::Relaxed);
        if seg == 0 {
            return None;
        }
        if seg != live.live_conn() {
            // Still connecting, or the stream broke meanwhile: flush whatever
            // audio did go out so its words don't leak into the next segment.
            let _ = live.cmd.send(Cmd::Finalize(None));
            return None;
        }
        // Recorded: the segment's audio exactly as streamed, and every raw
        // message the stream sent for it.
        let session = self.session(std::mem::take(&mut *live.fed.lock().unwrap_or_else(|p| p.into_inner())));
        let (tx, rx) = oneshot::channel();
        live.cmd.send(Cmd::Finalize(Some(tx))).ok()?;
        // No deadline: the finals come, or the stream breaks (and drops `tx`).
        match rx.await {
            Ok((text, raw)) => {
                let mut session = session;
                for msg in &raw {
                    session.message(msg.as_bytes());
                }
                session.finish(Ok(text.as_bytes()));
                Some(text)
            }
            _ => {
                warn!(target: "deepgram", "live stream broke before it finalized — using the pre-recorded API");
                session.finish(Err(&anyhow::anyhow!("live stream broke before it finalized")));
                None
            }
        }
    }
}

#[async_trait]
impl SpeechDecoder for DeepgramStt {
    async fn transcribe(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        if let Some(live) = &self.live {
            if let Some(text) = self.finalize(live).await {
                let text = text.trim();
                return Ok((!text.is_empty()).then(|| text.to_string()));
            }
        }
        self.batch(pcm).await
    }

    fn feed(&self, pcm: &[f32]) {
        let Some(live) = &self.live else { return };
        let now = live.live_conn();
        // The segment's first audio pins it to the live connection — or, while
        // one is being made, to that one (its audio queues until it is up).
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
            let _ = live.cmd.send(Cmd::Audio(bytes));
        }
    }

    fn links(&self) -> Option<mpsc::UnboundedReceiver<Link>> {
        self.live.as_ref()?.links.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn hearing(&self) -> Option<watch::Receiver<String>> {
        self.live.as_ref().map(|l| l.hearing.clone())
    }

    fn discard(&self) {
        if let Some(live) = &self.live {
            if live.seg_conn.swap(0, Ordering::Relaxed) != 0 {
                let _ = live.cmd.send(Cmd::Finalize(None)); // flush it; its finals are dropped
                // Still streamed (and billed): recorded as abandoned, with its audio.
                drop(self.session(std::mem::take(&mut *live.fed.lock().unwrap_or_else(|p| p.into_inner()))));
            }
        }
    }
}

/// Own the live socket for the call: connect (and reconnect), stream audio,
/// finalize on request, keep it alive. Ends when the backend is dropped.
async fn live_task(url: String, key: String, mut rx: mpsc::UnboundedReceiver<Cmd>, conn: Arc<AtomicU64>, attempt: Arc<AtomicU64>, heard: watch::Sender<String>, links: mpsc::UnboundedSender<Link>) {
    // Since the connection was first tried, or lost.
    let mut since = std::time::Instant::now();
    loop {
        // Commands queue in the channel while this connects.
        let ws = match connect(&url, &key).await {
            Ok(ws) => ws,
            Err(e) => {
                warn!(target: "deepgram", "live stream: {e:#}");
                let _ = links.send(Link::Failed(since.elapsed(), format!("{e:#}")));
                since = std::time::Instant::now();
                attempt.fetch_add(1, Ordering::Relaxed); // its queued audio is dropped
                if !drain_for(&mut rx, Duration::from_secs(2)).await {
                    return;
                }
                continue;
            }
        };
        info!(target: "deepgram", "🎙️ live stream open");
        let _ = links.send(Link::Open(since.elapsed()));
        conn.store(attempt.load(Ordering::Relaxed), Ordering::Relaxed);
        let (mut tx, mut incoming) = ws.split();
        // Finals since the last Finalize, and who waits for each Finalize.
        let mut finals: Vec<String> = Vec::new();
        // Every raw message since the last Finalize answer (for the trace).
        let mut raw: Vec<String> = Vec::new();
        let mut waiting: std::collections::VecDeque<Option<oneshot::Sender<(String, Vec<String>)>>> = Default::default();
        let mut keepalive = tokio::time::interval(KEEPALIVE);
        let mut lost: Option<String> = None;
        let closed = loop {
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Audio(pcm)) => if tx.send(Message::binary(pcm)).await.is_err() { break false },
                    Some(Cmd::Finalize(reply)) => {
                        tracing::debug!(target: "deepgram", discard = reply.is_none(), pending = waiting.len(), "→ Finalize");
                        waiting.push_back(reply);
                        if tx.send(Message::text(r#"{"type":"Finalize"}"#)).await.is_err() { break false }
                    }
                    None => {
                        let _ = tx.send(Message::text(r#"{"type":"CloseStream"}"#)).await;
                        break true;
                    }
                },
                msg = incoming.next() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        raw.push(t.to_string());
                        let Ok(r) = serde_json::from_str::<LiveResult>(&t) else { continue };
                        let words = r.channel.and_then(|c| c.alternatives.into_iter().next()).map(|a| a.transcript.trim().to_string()).unwrap_or_default();
                        if r.is_final && !words.is_empty() {
                            finals.push(words.clone());
                        }
                        // Shown as the user speaks: the finals so far, then the interim guess.
                        let interim = if r.is_final { "" } else { words.as_str() };
                        let shown = finals.iter().map(String::as_str).chain([interim]).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
                        heard.send_if_modified(|h| (*h != shown).then(|| *h = shown).is_some());
                        if r.from_finalize {
                            heard.send_if_modified(|h| !std::mem::take(h).is_empty());
                            let text = std::mem::take(&mut finals).join(" ");
                            tracing::debug!(target: "deepgram", %text, pending = waiting.len(), "← finalized");
                            let messages = std::mem::take(&mut raw);
                            match waiting.pop_front() {
                                Some(Some(reply)) => {
                                    let _ = reply.send((text, messages));
                                }
                                Some(None) => {}
                                None => warn!(target: "deepgram", %text, "a Finalize answer nobody asked for"),
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        warn!(target: "deepgram", "live stream: {e}");
                        lost = Some(e.to_string());
                        break false;
                    }
                    None => {
                        lost = Some("the server closed it".into());
                        break false;
                    }
                },
                _ = keepalive.tick() => if tx.send(Message::text(r#"{"type":"KeepAlive"}"#)).await.is_err() { break false },
            }
        };
        conn.store(0, Ordering::Relaxed); // pending finalizes fall back to the pre-recorded API
        attempt.fetch_add(1, Ordering::Relaxed);
        if closed {
            return;
        }
        let _ = links.send(Link::Lost(lost.unwrap_or_else(|| "closed".into())));
        since = std::time::Instant::now();
    }
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(url: &str, key: &str) -> anyhow::Result<Socket> {
    let mut req = url.into_client_request()?;
    req.headers_mut().insert("Authorization", format!("Token {key}").parse()?);
    Ok(tokio_tungstenite::connect_async(req).await?.0)
}

/// While disconnected: drop audio and unanswerable finalizes for `wait`.
/// `false` once the backend is gone.
async fn drain_for(rx: &mut mpsc::UnboundedReceiver<Cmd>, wait: Duration) -> bool {
    let until = tokio::time::Instant::now() + wait;
    loop {
        match tokio::time::timeout_at(until, rx.recv()).await {
            Ok(Some(_)) => {}
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

#[derive(Deserialize)]
struct LiveResult {
    #[serde(default)]
    is_final: bool,
    #[serde(default)]
    from_finalize: bool,
    channel: Option<Channel>,
}

#[derive(Deserialize)]
struct Response {
    results: Results,
}
#[derive(Deserialize)]
struct Results {
    channels: Vec<Channel>,
}
#[derive(Deserialize)]
struct Channel {
    alternatives: Vec<Alternative>,
}
#[derive(Deserialize)]
struct Alternative {
    transcript: String,
}

/// The best transcript, if any words were heard.
fn transcript(r: Response) -> Option<String> {
    let text = r.results.channels.into_iter().next()?.alternatives.into_iter().next()?.transcript;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_alternative_is_the_transcript() {
        let r: Response = serde_json::from_str(r#"{"metadata":{},"results":{"channels":[{"alternatives":[{"transcript":" Hey. Tell me a fact. ","confidence":0.99}]}]}}"#).unwrap();
        assert_eq!(transcript(r).as_deref(), Some("Hey. Tell me a fact."));
        let r: Response = serde_json::from_str(r#"{"results":{"channels":[{"alternatives":[{"transcript":""}]}]}}"#).unwrap();
        assert_eq!(transcript(r), None);
    }

    #[test]
    fn live_results_parse_finals_and_the_finalize_marker() {
        let r: LiveResult = serde_json::from_str(r#"{"type":"Results","is_final":true,"from_finalize":true,"channel":{"alternatives":[{"transcript":"hi there"}]}}"#).unwrap();
        assert!(r.is_final && r.from_finalize);
        let r: LiveResult = serde_json::from_str(r#"{"type":"Metadata","request_id":"x"}"#).unwrap();
        assert!(!r.is_final && r.channel.is_none());
    }
}
