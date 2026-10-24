//! # `trace` — every provider call, exactly as it went
//!
//! A backend opens a [`Span`] per API call and records what went over the
//! wire: the exact request body, the exact response (every streamed chunk,
//! with its arrival time), audio in and out as PCM, response headers (request
//! ids, rate limits, …) and the usage the API reported. The span is handed to
//! a [`Tracer`] when it ends — or when it is dropped half-way (a barge-in
//! cancelling a stream is recorded as `abandoned`, with what arrived).
//!
//! Recording never blocks the pipeline: spans go into an unbounded queue a
//! store drains on its own thread (see the `vesper-trace` crate).

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;

/// What kind of work a call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Stt,
    Llm,
    Tts,
    /// System 1: turn judge / answer checks.
    Judge,
    Embed,
    /// A prompt-cache warm-up for the LLM (`max_tokens` 1; nobody reads it).
    Warm,
}

impl Task {
    pub fn name(self) -> &'static str {
        match self {
            Task::Stt => "stt",
            Task::Llm => "llm",
            Task::Tts => "tts",
            Task::Judge => "judge",
            Task::Embed => "embed",
            Task::Warm => "llm_warm",
        }
    }
}

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Error,
    /// Dropped before it finished (e.g. a barge-in cancelled the stream).
    Abandoned,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Abandoned => "abandoned",
        }
    }
}

/// A body as sent or received, byte for byte.
#[derive(Debug, Clone)]
pub struct Body {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// Mono i16 LE PCM exactly as sent / received.
#[derive(Debug, Clone)]
pub struct Audio {
    pub pcm: Vec<u8>,
    pub sample_rate: u32,
}

/// What the API reported (or what was measured, for audio).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// As reported by the API (e.g. OpenRouter's `usage.cost`), in USD.
    pub cost_usd: Option<f64>,
    /// Audio heard (STT) or spoken (TTS).
    pub audio_ms: Option<u64>,
    /// Characters synthesised (TTS).
    pub chars: Option<u64>,
}

/// One provider call, complete.
#[derive(Debug, Clone)]
pub struct Record {
    pub id: String,
    pub call_id: Arc<str>,
    pub task: Task,
    /// The provider's API (`openai`, `deepgram`, `fish`, …) and endpoint.
    pub api: String,
    pub base_url: String,
    pub model: String,
    /// Unix ms.
    pub started_at_ms: u64,
    /// Since start: first response byte, and the end.
    pub first_byte_ms: Option<u64>,
    pub duration_ms: u64,
    pub outcome: Outcome,
    pub error: Option<String>,
    pub request: Option<Body>,
    pub response: Option<Body>,
    /// Streamed response chunks: (ms since start, bytes).
    pub chunks: Vec<(u64, Vec<u8>)>,
    pub headers: Vec<(String, String)>,
    pub audio_in: Option<Audio>,
    pub audio_out: Option<Audio>,
    pub usage: Usage,
}

/// What a store receives: provider calls, call boundaries, and the call's
/// session events.
#[derive(Debug, Clone)]
pub enum Entry {
    CallStarted { call_id: Arc<str>, at_ms: u64, origin: String },
    CallEnded { call_id: Arc<str>, at_ms: u64 },
    Request(Box<Record>),
    /// Session event `seq` (from 1, none skipped) at `t_ms` into the call, in
    /// turn `turn` at stage `stage`: the `event` (JSON), the state fields it
    /// changed (`diff`, a JSON merge patch) and — at the first event and every
    /// phase change — the whole state after it (`snapshot`).
    Event { call_id: Arc<str>, seq: u64, t_ms: u64, turn: u64, stage: String, kind: String, event: String, diff: Option<String>, snapshot: Option<String> },
}

/// Where spans go (cheap to clone; a disabled tracer records nothing).
#[derive(Debug, Clone, Default)]
pub struct Tracer {
    sink: Option<(mpsc::UnboundedSender<Entry>, Arc<str>)>,
}

impl Tracer {
    /// Record into `sink` as part of call `call_id`.
    pub fn new(sink: mpsc::UnboundedSender<Entry>, call_id: &str) -> Self {
        Self { sink: Some((sink, call_id.into())) }
    }

    /// Records nothing.
    pub fn off() -> Self {
        Self::default()
    }

    pub fn is_on(&self) -> bool {
        self.sink.is_some()
    }

    /// Open a span for one call to `api` at `base_url` with `model`.
    pub fn span(&self, task: Task, api: &str, base_url: &str, model: &str) -> Span {
        Span {
            sink: self.sink.clone(),
            began: Instant::now(),
            rec: Some(Record {
                id: new_id(),
                call_id: self.sink.as_ref().map_or_else(|| Arc::from(""), |(_, c)| c.clone()),
                task,
                api: api.to_string(),
                base_url: base_url.to_string(),
                model: model.to_string(),
                started_at_ms: now_ms(),
                first_byte_ms: None,
                duration_ms: 0,
                outcome: Outcome::Abandoned,
                error: None,
                request: None,
                response: None,
                chunks: Vec::new(),
                headers: Vec::new(),
                audio_in: None,
                audio_out: None,
                usage: Usage::default(),
            }),
        }
    }
}

/// One call being recorded. Every setter is a no-op on a disabled tracer.
#[derive(Debug)]
pub struct Span {
    sink: Option<(mpsc::UnboundedSender<Entry>, Arc<str>)>,
    began: Instant,
    rec: Option<Record>,
}

impl Span {
    fn rec(&mut self) -> Option<&mut Record> {
        self.sink.as_ref()?;
        self.rec.as_mut()
    }

    fn since_ms(&self) -> u64 {
        self.began.elapsed().as_millis() as u64
    }

    /// The exact request body.
    pub fn request(&mut self, content_type: &str, bytes: &[u8]) {
        if let Some(r) = self.rec() {
            r.request = Some(Body { content_type: content_type.to_string(), bytes: bytes.to_vec() });
        }
    }

    /// The exact response body (non-streamed).
    pub fn response(&mut self, content_type: &str, bytes: &[u8]) {
        self.first_byte();
        if let Some(r) = self.rec() {
            r.response = Some(Body { content_type: content_type.to_string(), bytes: bytes.to_vec() });
        }
    }

    /// One streamed response chunk, as it arrived.
    pub fn chunk(&mut self, bytes: &[u8]) {
        self.first_byte();
        let t = self.since_ms();
        if let Some(r) = self.rec() {
            r.chunks.push((t, bytes.to_vec()));
        }
    }

    /// The first response byte arrived (kept only the first time).
    pub fn first_byte(&mut self) {
        let t = self.since_ms();
        if let Some(r) = self.rec() {
            r.first_byte_ms.get_or_insert(t);
        }
    }

    /// A response header worth keeping (request id, rate limits, …).
    pub fn header(&mut self, name: &str, value: &str) {
        if let Some(r) = self.rec() {
            r.headers.push((name.to_string(), value.to_string()));
        }
    }

    /// Audio sent (i16 LE mono).
    pub fn audio_in(&mut self, pcm: &[u8], sample_rate: u32) {
        if let Some(r) = self.rec() {
            r.audio_in.get_or_insert_with(|| Audio { pcm: Vec::new(), sample_rate }).pcm.extend_from_slice(pcm);
        }
    }

    /// Audio received (i16 LE mono); streamed pieces append.
    pub fn audio_out(&mut self, pcm: &[u8], sample_rate: u32) {
        self.first_byte();
        if let Some(r) = self.rec() {
            r.audio_out.get_or_insert_with(|| Audio { pcm: Vec::new(), sample_rate }).pcm.extend_from_slice(pcm);
        }
    }

    /// Usage the API reported; set fields overwrite, unset ones are kept.
    pub fn usage(&mut self, u: Usage) {
        if let Some(r) = self.rec() {
            let m = &mut r.usage;
            m.input_tokens = u.input_tokens.or(m.input_tokens);
            m.output_tokens = u.output_tokens.or(m.output_tokens);
            m.cost_usd = u.cost_usd.or(m.cost_usd);
            m.audio_ms = u.audio_ms.or(m.audio_ms);
            m.chars = u.chars.or(m.chars);
        }
    }

    /// The call finished: `Ok`, or the error it failed with.
    pub fn finish(mut self, result: Result<(), &anyhow::Error>) {
        if let Some(r) = self.rec() {
            match result {
                Ok(()) => r.outcome = Outcome::Ok,
                Err(e) => {
                    r.outcome = Outcome::Error;
                    r.error = Some(format!("{e:#}"));
                }
            }
        }
        self.emit();
    }

    fn emit(&mut self) {
        let t = self.since_ms();
        if let (Some((sink, _)), Some(mut rec)) = (self.sink.take(), self.rec.take()) {
            rec.duration_ms = t;
            // Audio defaults its measured length when the API reported none.
            let audio = rec.audio_in.as_ref().or(rec.audio_out.as_ref());
            if rec.usage.audio_ms.is_none() {
                rec.usage.audio_ms = audio.map(|a| a.pcm.len() as u64 / 2 * 1000 / a.sample_rate.max(1) as u64);
            }
            let _ = sink.send(Entry::Request(Box::new(rec)));
        }
    }
}

impl Drop for Span {
    /// Dropped before `finish` (a cancelled stream): recorded as abandoned,
    /// with everything that did arrive.
    fn drop(&mut self) {
        self.emit();
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A unique id: time + randomness, hex (no uuid dependency in the core).
fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{:x}-{seq:x}", std::process::id())
}

/// Tell the store a call started / ended (no-op when off).
impl Tracer {
    pub fn call_started(&self, origin: &str) {
        if let Some((sink, call)) = &self.sink {
            let _ = sink.send(Entry::CallStarted { call_id: call.clone(), at_ms: now_ms(), origin: origin.to_string() });
        }
    }

    pub fn call_ended(&self) {
        if let Some((sink, call)) = &self.sink {
            let _ = sink.send(Entry::CallEnded { call_id: call.clone(), at_ms: now_ms() });
        }
    }

    /// Record session event `seq` at `t_ms` into the call (see [`Entry::Event`]).
    #[allow(clippy::too_many_arguments)]
    pub fn event(&self, seq: u64, t_ms: u64, turn: u64, stage: &str, event: &crate::SessionEvent, diff: Option<&serde_json::Value>, snapshot: Option<&serde_json::Value>) {
        if let Some((sink, call)) = &self.sink {
            let json = serde_json::to_value(event).unwrap_or_default();
            let kind = json["type"].as_str().unwrap_or_default().to_string();
            let _ = sink.send(Entry::Event {
                call_id: call.clone(),
                seq,
                t_ms,
                turn,
                stage: stage.to_string(),
                kind,
                event: json.to_string(),
                diff: diff.map(|d| d.to_string()),
                snapshot: snapshot.map(|s| s.to_string()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_records_exactly_what_it_was_given_and_never_blocks() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let tracer = Tracer::new(tx, "call-1");
        let mut span = tracer.span(Task::Llm, "openai", "https://x/v1", "m");
        span.request("application/json", br#"{"a":1}"#);
        span.chunk(b"data: {\"x\":1}\n\n");
        span.chunk(b"data: [DONE]\n\n");
        span.usage(Usage { input_tokens: Some(12), output_tokens: Some(3), cost_usd: Some(0.0001), ..Usage::default() });
        span.finish(Ok(()));
        let Entry::Request(r) = rx.try_recv().unwrap() else { panic!() };
        assert_eq!((r.task, r.outcome, &*r.call_id), (Task::Llm, Outcome::Ok, "call-1"));
        assert_eq!(r.request.unwrap().bytes, br#"{"a":1}"#);
        assert_eq!(r.chunks.len(), 2);
        assert_eq!(r.usage.input_tokens, Some(12));

        // Dropped mid-way: abandoned, with what arrived.
        let mut span = tracer.span(Task::Tts, "fish", "https://y", "s2");
        span.audio_out(&[0, 0, 1, 0], 16_000);
        drop(span);
        let Entry::Request(r) = rx.try_recv().unwrap() else { panic!() };
        assert_eq!(r.outcome, Outcome::Abandoned);
        assert_eq!(r.audio_out.unwrap().pcm.len(), 4);

        // Off: nothing recorded, nothing to wait for.
        let mut span = Tracer::off().span(Task::Stt, "d", "u", "m");
        span.request("x", b"y");
        span.finish(Ok(()));
    }
}
