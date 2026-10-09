//! Fish Audio's live TTS (`wss://…/v1/tts/live`): one WebSocket per reply.
//! MessagePack both ways — `start` (the voice and format), then `text` +
//! `flush` per sentence and `stop` at the end; back come `audio` events (PCM)
//! and a `finish`. No word timings on this endpoint.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::stream::SplitSink;
use futures::{SinkExt, StreamExt};
use rmpv::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use vesper::audio::i16_bytes_to_f32;
use vesper::error::transient;
use vesper::traits::{LiveSpeech, Voiced};
use vesper::trace::Usage;
use vesper_http::Session;

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub struct FishLive {
    sink: SplitSink<Socket, Message>,
    /// Reads the audio until `finish`; its result is the session's.
    reader: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
    /// The current reply's record (from its first text) and the text sent in it.
    reply: Arc<Mutex<Option<(Session, String)>>>,
    /// A new record, for each reply over the connection.
    new_trace: Tracer,
}

/// Makes the record of one reply over a live connection.
pub(crate) type Tracer = Arc<dyn Fn() -> Session + Send + Sync>;

/// Close a reply's record: the characters it sent, and how it ended.
fn close_record(rec: Option<(Session, String)>, result: Result<(), &anyhow::Error>) {
    if let Some((mut trace, said)) = rec {
        trace.usage(Usage { chars: Some(said.chars().count() as u64), ..Usage::default() });
        match result {
            Ok(()) => trace.finish(Ok(said.as_bytes())),
            Err(e) => trace.finish(Err(e)),
        }
    }
}

impl Drop for FishLive {
    /// A dropped session (a barge-in) stops reading at once.
    fn drop(&mut self) {
        if let Some(r) = self.reader.take() {
            r.abort();
        }
    }
}

/// `{key: value, …}` as MessagePack.
pub(crate) fn pack(pairs: Vec<(&str, Value)>) -> Vec<u8> {
    let map = Value::Map(pairs.into_iter().map(|(k, v)| (Value::from(k), v)).collect());
    let mut b = Vec::new();
    rmpv::encode::write_value(&mut b, &map).expect("writing to a Vec");
    b
}

/// The `event` of a server message and the message itself.
fn unpack(bytes: &[u8]) -> Option<(String, Value)> {
    let v = rmpv::decode::read_value(&mut &bytes[..]).ok()?;
    let event = field(&v, "event")?.as_str()?.to_string();
    Some((event, v))
}

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_map()?.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v)
}

/// Open a live session: connect, send `start` (`request`: the voice and
/// format), and read its audio into `out` until it finishes.
pub(crate) async fn open(url: &str, key: &str, model: &str, request: Value, rate: u32, out: mpsc::Sender<Voiced>, new_trace: Tracer) -> anyhow::Result<FishLive> {
    let mut req = url.into_client_request()?;
    req.headers_mut().insert("Authorization", format!("Bearer {key}").parse()?);
    req.headers_mut().insert("model", model.parse()?);
    let (ws, _) = tokio_tungstenite::connect_async(req).await.map_err(|e| transient(anyhow::anyhow!("live TTS connect: {e}")))?;
    let (mut sink, mut stream) = ws.split();
    sink.send(Message::binary(pack(vec![("event", "start".into()), ("request", request)]))).await?;
    let reply: Arc<Mutex<Option<(Session, String)>>> = Arc::default();
    let rec = reply.clone();
    let reader = tokio::spawn(async move {
        let mut odd: Option<u8> = None; // a sample split across two events
        let result = loop {
            let msg = match stream.next().await {
                Some(Ok(Message::Binary(b))) => b,
                Some(Ok(Message::Close(_))) | None => break Err(transient(anyhow::anyhow!("live TTS closed before it finished"))),
                Some(Ok(_)) => continue,
                Some(Err(e)) => break Err(transient(anyhow::anyhow!("live TTS: {e}"))),
            };
            let Some((event, v)) = unpack(&msg) else { continue };
            match event.as_str() {
                "audio" => {
                    let Some(bytes) = field(&v, "audio").and_then(Value::as_slice) else { continue };
                    let mut pcm: Vec<u8> = odd.take().into_iter().chain(bytes.iter().copied()).collect();
                    if pcm.len() % 2 == 1 {
                        odd = pcm.pop();
                    }
                    if let Some((trace, _)) = rec.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                        trace.message(&msg);
                        trace.audio_out(&pcm, rate);
                    }
                    if out.send(Voiced { pcm: i16_bytes_to_f32(&pcm), words: Vec::new() }).await.is_err() {
                        break Ok(()); // nobody listens any more (barge-in)
                    }
                }
                "finish" => {
                    if let Some((trace, _)) = rec.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                        trace.message(&msg);
                    }
                    break match field(&v, "reason").and_then(Value::as_str) {
                        Some("error") => Err(anyhow::anyhow!("live TTS finished with an error")),
                        _ => Ok(()),
                    };
                }
                _ => {
                    if let Some((trace, _)) = rec.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                        trace.message(&msg);
                    }
                }
            }
        };
        close_record(rec.lock().unwrap_or_else(|p| p.into_inner()).take(), result.as_ref().map(|_| ()));
        result
    });
    Ok(FishLive { sink, reader: Some(reader), reply, new_trace })
}

#[async_trait]
impl LiveSpeech for FishLive {
    async fn say(&mut self, text: &str) -> anyhow::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.sink.send(Message::binary(pack(vec![("event", "text".into()), ("text", text.into())]))).await?;
        // A reply's record starts with its first text (not when the connection opened).
        let mut reply = self.reply.lock().unwrap_or_else(|p| p.into_inner());
        reply.get_or_insert_with(|| ((self.new_trace)(), String::new())).1.push_str(text);
        Ok(())
    }

    async fn flush(&mut self) -> anyhow::Result<()> {
        self.sink.send(Message::binary(pack(vec![("event", "flush".into())]))).await?;
        Ok(())
    }

    fn reply_done(&mut self) {
        close_record(self.reply.lock().unwrap_or_else(|p| p.into_inner()).take(), Ok(()));
    }

    async fn finish(mut self: Box<Self>) -> anyhow::Result<()> {
        let stopped = self.sink.send(Message::binary(pack(vec![("event", "stop".into())]))).await;
        let reader = self.reader.take().expect("finished once");
        let read = reader.await.map_err(|e| anyhow::anyhow!("live TTS reader: {e}"))?;
        read.and(stopped.map_err(anyhow::Error::from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_round_trip_through_messagepack() {
        let b = pack(vec![("event", "audio".into()), ("audio", Value::Binary(vec![1, 0, 2, 0]))]);
        let (event, v) = unpack(&b).unwrap();
        assert_eq!(event, "audio");
        assert_eq!(field(&v, "audio").and_then(Value::as_slice), Some(&[1u8, 0, 2, 0][..]));
        assert_eq!(unpack(&pack(vec![("event", "finish".into()), ("reason", "stop".into())])).unwrap().0, "finish");
    }
}
