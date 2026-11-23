//! # `vesper-http` — the transport every provider backend calls through
//!
//! Backends never talk to `reqwest` or to the tracer: they build a [`Call`]
//! (Builder) on the [`Http`] they were given (dependency injection, one per
//! session) and send it. The transport does the rest in one place: the
//! request goes out byte for byte as recorded, the response is recorded
//! exactly as it comes back (streamed chunks with their arrival time), along
//! with headers, reported usage and audio — and errors are classified the
//! same way for every provider. Turning tracing off, or changing what is
//! recorded, never touches a backend.
//!
//! ```ignore
//! let raw = http.call(Task::Llm, "openai", base, model, "LLM")
//!     .post(url).bearer(key).json(&body)?
//!     .send().await?;                       // exact bytes, recorded
//! ```
//!
//! Protocols that are not request/response (a live WebSocket) record their
//! exchanges through a [`Session`] from the same transport.

use std::collections::BTreeMap;
use std::pin::Pin;

use futures::{Stream, StreamExt};
use vesper::error::{http_error, transient};
use vesper::trace::{Span, Task, Tracer, Usage};

/// The transport handed to every backend (cheap to clone).
#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    tracer: Tracer,
}

impl Http {
    /// Calls are recorded into `tracer` (use `Tracer::off()` to record nothing).
    pub fn new(tracer: Tracer) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder().build()?;
        Ok(Self { client, tracer })
    }

    /// No recording (tests, tools).
    pub fn untraced() -> anyhow::Result<Self> {
        Self::new(Tracer::off())
    }

    /// Whether calls are recorded (to skip keeping audio for nothing).
    pub fn records(&self) -> bool {
        self.tracer.is_on()
    }

    /// Begin describing one call. `what` names it in error messages.
    pub fn call(&self, task: Task, api: &str, base_url: &str, model: &str, what: &str) -> Call {
        Call {
            client: self.client.clone(),
            span: self.tracer.span(task, api, base_url, model),
            what: what.to_string(),
            url: String::new(),
            get: false,
            headers: Vec::new(),
            body: None,
            audio_out: None,
        }
    }

    /// A long-lived exchange (e.g. one utterance over a live WebSocket).
    pub fn session(&self, task: Task, api: &str, base_url: &str, model: &str) -> Session {
        Session { span: self.tracer.span(task, api, base_url, model) }
    }
}

enum Body {
    Bytes { content_type: String, bytes: Vec<u8> },
    Multipart(reqwest::multipart::Form),
}

/// One request/response call being described (Builder), then sent.
pub struct Call {
    client: reqwest::Client,
    span: Span,
    what: String,
    url: String,
    get: bool,
    headers: Vec<(String, String)>,
    body: Option<Body>,
    /// The response is (or carries) audio out.
    audio_out: Option<AudioOut>,
}

/// How a response carries its audio (i16 LE mono PCM).
#[derive(Clone, Copy)]
enum AudioOut {
    /// The body is the PCM, at this rate.
    Raw(u32),
    /// An event stream whose `data:` JSON holds base64 PCM in `field`; the
    /// events are recorded as they came, the decoded audio as audio out.
    Events { rate: u32, field: &'static str },
}

impl Call {
    pub fn post(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    pub fn get(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self.get = true;
        self
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    /// `Authorization: Bearer <key>` (skipped for an empty key).
    pub fn bearer(self, key: &str) -> Self {
        if key.is_empty() {
            self
        } else {
            self.header("authorization", format!("Bearer {key}"))
        }
    }

    /// A JSON body, serialised once: exactly these bytes are sent and recorded.
    pub fn json(self, body: &impl serde::Serialize) -> anyhow::Result<Self> {
        Ok(self.body("application/json", serde_json::to_vec(body)?))
    }

    pub fn body(mut self, content_type: &str, bytes: Vec<u8>) -> Self {
        self.span.request(content_type, &bytes);
        self.body = Some(Body::Bytes { content_type: content_type.to_string(), bytes });
        self
    }

    /// A multipart form of text `fields` plus one audio file: the fields are
    /// recorded as JSON, the audio as audio in (`pcm`: i16 LE mono at `rate`).
    pub fn multipart_audio(mut self, fields: &[(&str, String)], file: (&str, Vec<u8>, &str), pcm: &[u8], rate: u32) -> anyhow::Result<Self> {
        let recorded: BTreeMap<&str, &str> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        self.span.request("multipart/form-data (fields)", &serde_json::to_vec(&recorded)?);
        self.span.audio_in(pcm, rate);
        let (name, bytes, mime) = file;
        let part = reqwest::multipart::Part::bytes(bytes).file_name(name.to_string()).mime_str(mime)?;
        let form = fields.iter().cloned().fold(reqwest::multipart::Form::new().part("file", part), |f, (k, v)| f.text(k.to_string(), v));
        self.body = Some(Body::Multipart(form));
        Ok(self)
    }

    /// An audio file as the body (`bytes`, e.g. a WAV): recorded as audio in
    /// (`pcm`: i16 LE mono at `rate`) — once, as a sound file — with the URL
    /// as the request.
    pub fn audio_upload(mut self, content_type: &str, bytes: Vec<u8>, pcm: &[u8], rate: u32) -> Self {
        self.span.request("text/uri-list", self.url.as_bytes());
        self.span.audio_in(pcm, rate);
        self.body = Some(Body::Bytes { content_type: content_type.to_string(), bytes });
        self
    }

    /// The response is raw PCM at `rate`: recorded as audio out.
    pub fn audio_out(mut self, rate: u32) -> Self {
        self.audio_out = Some(AudioOut::Raw(rate));
        self
    }

    /// The response is an event stream whose `data:` JSON carries base64 PCM
    /// at `rate` in `field`: recorded exactly, plus that audio decoded.
    pub fn audio_events(mut self, rate: u32, field: &'static str) -> Self {
        self.audio_out = Some(AudioOut::Events { rate, field });
        self
    }

    /// Usage known before the call (e.g. characters synthesised).
    pub fn usage(mut self, usage: Usage) -> Self {
        self.span.usage(usage);
        self
    }

    async fn request(&mut self) -> anyhow::Result<reqwest::Response> {
        let mut req = if self.get { self.client.get(&self.url) } else { self.client.post(&self.url) };
        for (name, value) in &self.headers {
            req = req.header(name, value);
        }
        req = match self.body.take() {
            Some(Body::Bytes { content_type, bytes }) => req.header("content-type", content_type).body(bytes),
            Some(Body::Multipart(form)) => req.multipart(form),
            None => req,
        };
        let resp = req.send().await.map_err(|e| transient(e.without_url()))?;
        for (name, value) in resp.headers() {
            if name != reqwest::header::SET_COOKIE {
                self.span.header(name.as_str(), value.to_str().unwrap_or("<binary>"));
            }
        }
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            self.span.response("text/plain", body.as_bytes());
            return Err(http_error(&self.what, status.as_u16(), &body));
        }
        Ok(resp)
    }

    /// Send; the whole response body, exactly (recorded, with the usage a
    /// JSON body reports).
    pub async fn send(mut self) -> anyhow::Result<Vec<u8>> {
        let result = async {
            let resp = self.request().await?;
            let ct = content_type(&resp);
            let raw = resp.bytes().await.map_err(|e| transient(e.without_url()))?.to_vec();
            match self.audio_out {
                Some(AudioOut::Raw(rate)) => self.span.audio_out(&raw, rate),
                Some(events @ AudioOut::Events { .. }) => {
                    self.span.response(&ct, &raw);
                    sse_lines(&mut Vec::new(), &raw, &mut self.span, Some(events));
                }
                None => {
                    self.span.response(&ct, &raw);
                    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) {
                        self.span.usage(usage_of(&json));
                    }
                }
            }
            Ok(raw)
        }
        .await;
        let Call { span, .. } = self;
        span.finish(result.as_ref().map(|_| ()));
        result
    }

    /// Send; the response as a stream of chunks, each recorded as it arrives.
    /// The call is recorded when the stream ends — or, if it is dropped
    /// first (a barge-in), as abandoned with what did arrive.
    pub async fn stream(mut self) -> anyhow::Result<Chunks> {
        let resp = match self.request().await {
            Ok(resp) => resp,
            Err(e) => {
                let Call { span, .. } = self;
                span.finish(Err(&e));
                return Err(e);
            }
        };
        let Call { span, audio_out, .. } = self;
        // Event streams report usage in a `data:` line (the final chunk).
        let sse = content_type(&resp).starts_with("text/event-stream").then(Vec::<u8>::new);
        let state = (resp.bytes_stream(), Some(span), audio_out, sse);
        Ok(Box::pin(futures::stream::unfold(state, |(mut body, mut span, audio_out, mut sse)| async move {
            match body.next().await {
                Some(Ok(chunk)) => {
                    if let Some(s) = span.as_mut() {
                        match audio_out {
                            Some(AudioOut::Raw(rate)) => s.audio_out(&chunk, rate),
                            _ => s.chunk(&chunk),
                        }
                        if let Some(buf) = sse.as_mut() {
                            sse_lines(buf, &chunk, s, audio_out);
                        }
                    }
                    Some((Ok(chunk.to_vec()), (body, span, audio_out, sse)))
                }
                Some(Err(e)) => {
                    let e = transient(e.without_url());
                    if let Some(s) = span.take() {
                        s.finish(Err(&e));
                    }
                    Some((Err(e), (body, span, audio_out, sse)))
                }
                None => {
                    if let Some(s) = span.take() {
                        s.finish(Ok(()));
                    }
                    None
                }
            }
        })))
    }
}

/// A streamed response body.
pub type Chunks = Pin<Box<dyn Stream<Item = anyhow::Result<Vec<u8>>> + Send>>;

/// Complete `data:` lines of an event stream: record any `usage` they
/// report, and the audio they carry.
fn sse_lines(buf: &mut Vec<u8>, chunk: &[u8], span: &mut Span, audio: Option<AudioOut>) {
    use base64::Engine;
    buf.extend_from_slice(chunk);
    while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buf.drain(..=nl).collect();
        let line = String::from_utf8_lossy(&line);
        let Some(data) = line.trim().strip_prefix("data:") else { continue };
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(data.trim()) {
            if json["usage"].is_object() {
                span.usage(usage_of(&json));
            }
            if let Some(AudioOut::Events { rate, field }) = audio {
                if let Some(Ok(pcm)) = json[field].as_str().map(|b64| base64::engine::general_purpose::STANDARD.decode(b64)) {
                    span.audio_out(&pcm, rate);
                }
            }
        }
    }
}

/// Usage from an OpenAI-style `usage` object (OpenRouter adds `cost` in USD).
pub fn usage_of(json: &serde_json::Value) -> Usage {
    let u = &json["usage"];
    let n = |keys: &[&str]| keys.iter().find_map(|k| u[k].as_u64());
    // Prompt tokens served from the provider's prompt cache (OpenAI / OpenRouter shape).
    if let (Some(cached), Some(prompt)) = (u["prompt_tokens_details"]["cached_tokens"].as_u64(), n(&["prompt_tokens"])) {
        tracing::info!(target: "llm", prompt, cached, "🧊 prompt cache: {cached} of {prompt} prompt tokens");
    }
    Usage {
        input_tokens: n(&["prompt_tokens", "input_tokens"]),
        output_tokens: n(&["completion_tokens", "output_tokens"]),
        cost_usd: u["cost"].as_f64(),
        ..Usage::default()
    }
}

fn content_type(resp: &reqwest::Response) -> String {
    resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string()
}

/// A long-lived exchange recorded as one call: audio sent, messages received.
pub struct Session {
    span: Span,
}

impl Session {
    /// What the exchange was opened with (e.g. the stream's URL).
    pub fn opened(mut self, content_type: &str, bytes: &[u8]) -> Self {
        self.span.request(content_type, bytes);
        self
    }

    pub fn audio_in(&mut self, pcm: &[u8], rate: u32) {
        self.span.audio_in(pcm, rate);
    }

    /// One message received, as it arrived.
    pub fn message(&mut self, bytes: &[u8]) {
        self.span.chunk(bytes);
    }

    /// Audio received (i16 LE mono); pieces append.
    pub fn audio_out(&mut self, pcm: &[u8], rate: u32) {
        self.span.audio_out(pcm, rate);
    }

    /// Usage known for the exchange (e.g. characters synthesised).
    pub fn usage(&mut self, usage: Usage) {
        self.span.usage(usage);
    }

    /// The exchange's result; the session is recorded.
    pub fn finish(mut self, result: Result<&[u8], &anyhow::Error>) {
        if let Ok(out) = result {
            self.span.response("text/plain", out);
        }
        self.span.finish(result.map(|_| ()));
    }
}
