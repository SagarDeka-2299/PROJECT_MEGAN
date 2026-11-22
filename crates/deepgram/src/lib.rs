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
//!
//! Flux (`flux-…`) streams on `/v2/listen`. VESPER decides when a turn ends, so
//! Flux's own detection is off and `ForceEndTurn` takes the place of `Finalize`.
//! It has no pre-recorded API (the fallback is [`FLUX_FALLBACK`]) and refuses
//! `KeepAlive`.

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
use vesper::traits::SpeechDecoder;

pub const BASE_URL: &str = "https://api.deepgram.com/v1";
const FLUX_FALLBACK: &str = "nova-3";

/// How long a Finalize may take before the pre-recorded API hears the segment
/// instead: Deepgram sometimes never answers one, and the turn would wait forever.
const FINALIZE_WITHIN: Duration = Duration::from_secs(2);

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
}

impl Live {
    fn live_conn(&self) -> u64 {
        self.conn.load(Ordering::Relaxed)
    }
}

/// Who gets a Finalize's answer (the finals and every raw message received
/// for them); `None`: dropped.
type FinalizeReply = Option<oneshot::Sender<(String, Vec<String>)>>;

enum Cmd {
    Audio(Vec<u8>),
    /// Send Finalize; the finals up to it (and every raw message received for
    /// them) go to `Some(reply)`, or are dropped.
    Finalize(FinalizeReply),
    /// A Finalize went unanswered: stop waiting for it, and for any before it.
    Forget,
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
        let flux = model.starts_with("flux");
        let batch_url = format!("{base}/listen?model={}&{lang}&smart_format=true", if flux { FLUX_FALLBACK } else { model });
        let socket = base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
        let live_url = if flux {
            let hint = if language.is_empty() || !model.ends_with("multi") { String::new() } else { format!("&language_hint={language}") };
            format!("{}/listen?model={model}{hint}&eot_threshold=1.0&eot_timeout_ms=60000&encoding=linear16&sample_rate={sample_rate}", socket.replacen("/v1", "/v2", 1))
        } else {
            let lang = if language.is_empty() { "language=multi".to_string() } else { format!("language={language}") };
            format!("{socket}/listen?model={model}&{lang}&smart_format=true&interim_results=true&encoding=linear16&sample_rate={sample_rate}&channels=1")
        };
        let live = tokio::runtime::Handle::try_current().ok().map(|rt| {
            let url = live_url.clone();
            let (cmd, rx) = mpsc::unbounded_channel();
            let (conn, attempt) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(1)));
            let (heard, hearing) = watch::channel(String::new());
            rt.spawn(live_task(flux, url, api_key.trim().to_string(), rx, conn.clone(), attempt.clone(), heard));
            Live { cmd, conn, attempt, seg_conn: AtomicU64::new(0), finalizing: tokio::sync::Mutex::new(()), fed: Default::default(), hearing }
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
        match tokio::time::timeout(FINALIZE_WITHIN, rx).await {
            Err(_) => {
                warn!(target: "deepgram", "no answer to a Finalize — using the pre-recorded API");
                let _ = live.cmd.send(Cmd::Forget);
                session.finish(Err(&anyhow::anyhow!("no answer to a Finalize")));
                None
            }
            Ok(Ok((text, raw))) => {
                let mut session = session;
                for msg in &raw {
                    session.message(msg.as_bytes());
                }
                session.finish(Ok(text.as_bytes()));
                Some(text)
            }
            Ok(Err(_)) => {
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
async fn live_task(flux: bool, url: String, key: String, mut rx: mpsc::UnboundedReceiver<Cmd>, conn: Arc<AtomicU64>, attempt: Arc<AtomicU64>, heard: watch::Sender<String>) {
    let mut first = true;
    loop {
        // Commands queue in the channel while this connects.
        let ws = match connect(&url, &key).await {
            Ok(ws) => ws,
            Err(e) => {
                warn!(target: "deepgram", "live stream: {e:#}");
                attempt.fetch_add(1, Ordering::Relaxed); // its queued audio is dropped
                if !drain_for(&mut rx, Duration::from_secs(2)).await {
                    return;
                }
                continue;
            }
        };
        if first {
            info!(target: "deepgram", "🎙️ live stream open");
            first = false;
        } else {
            info!(target: "deepgram", "🎙️ live stream reconnected");
        }
        conn.store(attempt.load(Ordering::Relaxed), Ordering::Relaxed);
        let (mut tx, mut incoming) = ws.split();
        // Finals since the last Finalize, and who waits for each Finalize.
        let mut finals: Vec<String> = Vec::new();
        // Every raw message since the last Finalize answer (for the trace).
        let mut raw: Vec<String> = Vec::new();
        let mut waiting: std::collections::VecDeque<FinalizeReply> = Default::default();
        let mut keepalive = tokio::time::interval(KEEPALIVE);
        let closed = loop {
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Audio(pcm)) => if tx.send(Message::binary(pcm)).await.is_err() { break false },
                    Some(Cmd::Finalize(reply)) => {
                        tracing::debug!(target: "deepgram", discard = reply.is_none(), pending = waiting.len(), "→ Finalize");
                        waiting.push_back(reply);
                        if tx.send(Message::text(if flux { r#"{"type":"ForceEndTurn"}"# } else { r#"{"type":"Finalize"}"# })).await.is_err() { break false }
                    }
                    Some(Cmd::Forget) => {
                        waiting.clear();
                        finals.clear();
                        raw.clear();
                    }
                    None => {
                        let _ = tx.send(Message::text(r#"{"type":"CloseStream"}"#)).await;
                        break true;
                    }
                },
                msg = incoming.next() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        raw.push(t.to_string());
                        if flux {
                            let show = |finals: &[String], words: &str| {
                                let shown = finals.iter().map(String::as_str).chain([words]).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
                                heard.send_if_modified(|h| (*h != shown).then(|| *h = shown).is_some());
                            };
                            match flux_said(&t) {
                                FluxSaid::Hearing(words) => show(&finals, &words),
                                FluxSaid::TurnEnded { words, forced } => {
                                    if !words.is_empty() {
                                        finals.push(words);
                                    }
                                    show(&finals, "");
                                    if forced {
                                        answer(&mut finals, &mut raw, &mut waiting, &heard);
                                    }
                                }
                                // Flux had not started a turn yet (a short word): nothing to answer with,
                                // so the pre-recorded API hears it.
                                FluxSaid::NoTurn if finals.is_empty() => drop(waiting.pop_front()),
                                FluxSaid::NoTurn => answer(&mut finals, &mut raw, &mut waiting, &heard),
                                FluxSaid::Other => {}
                            }
                            continue;
                        }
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
                            answer(&mut finals, &mut raw, &mut waiting, &heard);
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        warn!(target: "deepgram", "live stream: {e}");
                        break false;
                    }
                    None => break false,
                },
                _ = keepalive.tick(), if !flux => if tx.send(Message::text(r#"{"type":"KeepAlive"}"#)).await.is_err() { break false },
            }
        };
        conn.store(0, Ordering::Relaxed); // pending finalizes fall back to the pre-recorded API
        attempt.fetch_add(1, Ordering::Relaxed);
        if closed {
            return;
        }
    }
}

/// The finals so far go to whoever waits for the oldest finalize.
fn answer(finals: &mut Vec<String>, raw: &mut Vec<String>, waiting: &mut std::collections::VecDeque<FinalizeReply>, heard: &watch::Sender<String>) {
    heard.send_if_modified(|h| !std::mem::take(h).is_empty());
    let text = std::mem::take(finals).join(" ");
    tracing::debug!(target: "deepgram", %text, pending = waiting.len(), "← finalized");
    let messages = std::mem::take(raw);
    match waiting.pop_front() {
        Some(Some(reply)) => {
            let _ = reply.send((text, messages));
        }
        Some(None) => {}
        None => warn!(target: "deepgram", %text, "a Finalize answer nobody asked for"),
    }
}

/// What a Flux message means here.
#[derive(Debug, PartialEq)]
enum FluxSaid {
    Hearing(String),
    /// `forced`: the answer to `ForceEndTurn`.
    TurnEnded { words: String, forced: bool },
    /// `ForceEndTurn` with no turn in progress.
    NoTurn,
    Other,
}

fn flux_said(message: &str) -> FluxSaid {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Message {
        #[serde(rename = "type")]
        kind: String,
        event: String,
        transcript: String,
        trigger: String,
        code: String,
        description: String,
    }
    let m: Message = serde_json::from_str(message).unwrap_or_default();
    let words = m.transcript.trim().to_string();
    match (m.kind.as_str(), m.event.as_str()) {
        ("TurnInfo", "EndOfTurn") => FluxSaid::TurnEnded { words, forced: m.trigger == "manual" },
        ("TurnInfo", _) => FluxSaid::Hearing(words),
        ("Warning", _) if m.code == "FORCE_END_TURN_NO_ACTIVE_TURN" => FluxSaid::NoTurn,
        ("Error", _) => {
            warn!(target: "deepgram", code = %m.code, "Flux: {}", m.description);
            FluxSaid::Other
        }
        _ => FluxSaid::Other,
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

    /// A stream that stays open and never answers: the segment goes on to the
    /// pre-recorded API (here, silence: nothing to send) instead of waiting forever.
    #[tokio::test]
    async fn an_unanswered_finalize_does_not_hang_the_turn() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        tokio::spawn(async move {
            let (socket, _) = server.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            while ws.next().await.is_some() {}
        });
        let stt = DeepgramStt::new(&url, "key", "nova-3", "", 16_000, Http::new(vesper::trace::Tracer::off()).unwrap()).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await; // connected
        let pcm = vec![0.0; 1_600];
        stt.feed(&pcm);
        let said = tokio::time::timeout(FINALIZE_WITHIN + Duration::from_secs(1), stt.transcribe(&pcm)).await;
        assert!(matches!(said, Ok(Ok(None))), "{said:?}");
    }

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

#[cfg(test)]
mod flux_tests {
    use super::*;

    #[test]
    fn flux_streams_on_v2_and_falls_back_to_nova() {
        let f = DeepgramStt::new("", "k", "flux-general-multi", "hi", 16000, Http::untraced().unwrap()).unwrap();
        assert!(f.live_url.starts_with("wss://api.deepgram.com/v2/listen?model=flux-general-multi&language_hint=hi&eot_threshold=1.0"), "{}", f.live_url);
        assert!(f.batch_url.contains("/v1/listen?model=nova-3"), "{}", f.batch_url);
        let n = DeepgramStt::new("", "k", "nova-3", "", 16000, Http::untraced().unwrap()).unwrap();
        assert!(n.live_url.starts_with("wss://api.deepgram.com/v1/listen?model=nova-3&language=multi"), "{}", n.live_url);
    }

    #[test]
    fn flux_messages_are_understood() {
        assert_eq!(flux_said(r#"{"type":"TurnInfo","event":"Update","transcript":" hello "}"#), FluxSaid::Hearing("hello".into()));
        assert_eq!(flux_said(r#"{"type":"TurnInfo","event":"EndOfTurn","transcript":"hi","trigger":"manual"}"#), FluxSaid::TurnEnded { words: "hi".into(), forced: true });
        assert_eq!(flux_said(r#"{"type":"TurnInfo","event":"EndOfTurn","transcript":"hi","trigger":"timeout"}"#), FluxSaid::TurnEnded { words: "hi".into(), forced: false });
        assert_eq!(flux_said(r#"{"type":"Warning","code":"FORCE_END_TURN_NO_ACTIVE_TURN"}"#), FluxSaid::NoTurn);
        assert_eq!(flux_said(r#"{"type":"Connected"}"#), FluxSaid::Other);
    }
}
