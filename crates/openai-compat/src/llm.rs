//! LLM (system 2) — streaming `POST /chat/completions`.
//!
//! Stateless: history and the system prompt arrive in every [`ChatPrompt`]
//! from the context engine, so a fallback provider continues seamlessly.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use vesper::traits::{ChatPrompt, LocalTools, ThinkingEngine, TokenStream, ToolRunner, ToolSpec};

use crate::endpoint::{Endpoint, OPENAI_BASE_URL};
use vesper::trace::Task;
use vesper_http::Http;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    /// Provider-specific fields merged into every request body.
    pub extra: Extra,
    /// What it can call.
    pub tools: Vec<ToolSpec>,
}

/// Rounds of tool calls in one reply; then it must answer.
const MAX_TOOL_ROUNDS: usize = 3;

/// Extra JSON fields for a request body, e.g. OpenRouter's
/// `{"reasoning": {"enabled": false}}` so a thinking model answers at once.
pub type Extra = serde_json::Map<String, serde_json::Value>;

impl Default for LlmConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "gpt-4o-mini".into(), temperature: 0.7, extra: Extra::new(), tools: Vec::new() }
    }
}

#[derive(Serialize)]
pub(crate) struct Msg<'a> {
    pub role: &'a str,
    pub content: &'a str,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [Value],
    stream: bool,
    stream_options: StreamOptions,
    temperature: f32,
    #[serde(skip_serializing_if = "<[Value]>::is_empty")]
    tools: &'a [Value],
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Value>,
    /// OpenRouter's sticky-routing key: every request of a call reaches the
    /// same provider, so its prompt cache (warmed ahead) is reused.
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(flatten)]
    extra: &'a Extra,
}

/// A warm-up: the same request, cut to one token and not streamed.
#[derive(Serialize)]
struct WarmRequest<'a> {
    model: &'a str,
    messages: Vec<Msg<'a>>,
    stream: bool,
    max_tokens: u32,
    temperature: f32,
    #[serde(skip_serializing_if = "<[Value]>::is_empty")]
    tools: &'a [Value],
    /// OpenRouter's sticky-routing key: every request of a call reaches the
    /// same provider, so its prompt cache (warmed ahead) is reused.
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(flatten)]
    extra: &'a Extra,
}

#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Delta,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolDelta>,
}

/// A piece of a tool call (they stream in parts, by `index`).
#[derive(Deserialize)]
struct ToolDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// A tool call as received so far.
#[derive(Default)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

pub struct OpenAiLlm {
    endpoint: Endpoint,
    temperature: f32,
    extra: Extra,
    /// One per call, sent to OpenRouter only (other APIs may reject the field).
    session_id: Option<String>,
    tools: Vec<ToolSpec>,
    declarations: Vec<Value>,
    runner: Option<Arc<dyn ToolRunner>>,
    /// Tests call a local server; a tool's URL otherwise must be public.
    allow_local_tools: bool,
}

impl OpenAiLlm {
    pub fn new(cfg: &LlmConfig, http: Http) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("LLM", &cfg.base_url, &cfg.api_key, &cfg.model, http)?,
            temperature: cfg.temperature,
            extra: cfg.extra.clone(),
            tools: cfg.tools.clone(),
            declarations: crate::tools::declarations(&cfg.tools),
            runner: None,
            allow_local_tools: false,
            session_id: cfg.base_url.contains("openrouter.ai").then(|| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                format!("vesper-{:x}-{:x}", now.as_millis(), now.subsec_nanos() ^ std::process::id())
            }),
        })
    }
}

impl OpenAiLlm {
    /// With `runner` for the tools that are not HTTP endpoints.
    pub fn with_runner(mut self, runner: Arc<dyn ToolRunner>) -> Self {
        self.runner = Some(runner);
        self
    }

    /// Tokens as they come; when the model calls tools instead, they run and it goes on.
    async fn reply(&self, prompt: &ChatPrompt, local: Option<Arc<dyn LocalTools>>) -> anyhow::Result<TokenStream> {
        let messages: Vec<Value> = messages(prompt).iter().map(serde_json::to_value).collect::<Result<_, _>>()?;
        self.reply_to(messages, local).await
    }

    async fn reply_to(&self, messages: Vec<Value>, local: Option<Arc<dyn LocalTools>>) -> anyhow::Result<TokenStream> {
        let chunks = self.request(&messages, true, local.as_ref()).await?;
        let run = Run { llm: self.shallow(), messages, chunks, lines: SseLines::default(), ready: VecDeque::new(), rounds: 0, local, stopped: false };
        Ok(Box::pin(futures::stream::try_unfold(run, |mut run| async move {
            loop {
                if let Some(token) = run.ready.pop_front() {
                    return Ok(Some((token, run)));
                }
                if run.stopped {
                    return Ok(None);
                }
                match run.chunks.next().await {
                    Some(bytes) => run.ready.extend(run.lines.push(&bytes?)),
                    None if run.lines.calls.is_empty() => return Ok(None),
                    None => run.next_round().await?,
                }
            }
        })))
    }

    /// One streaming request, `offer_tools` or not.
    async fn request(&self, messages: &[Value], offer_tools: bool, local: Option<&Arc<dyn LocalTools>>) -> anyhow::Result<vesper_http::Chunks> {
        let mut tools: Vec<Value> = if offer_tools { self.declarations.iter().cloned().chain(local.into_iter().flat_map(|l| l.declarations())).collect() } else { Vec::new() };
        // Code mode, beside the tools (hybrid): one `run_code` taking TypeScript against their typed API.
        if let Some(api) = self.runner.as_ref().filter(|_| offer_tools).and_then(|r| r.code_api(&self.tools, local)) {
            tools.push(json!({ "type": "function", "function": {
                "name": "run_code",
                "description": format!("{CODE_MODE}\n\n```ts\n{api}\n```"),
                "parameters": { "type": "object", "properties": { "code": { "type": "string", "description": "The body of an async function: TypeScript statements; `return` what you want back." } }, "required": ["code"] },
            } }));
        }
        // One tool to force: by name. Several: any of them now, the rest next round.
        let forced = local.filter(|_| offer_tools).map(|l| l.forced()).unwrap_or_default();
        let tool_choice = match forced.as_slice() {
            [] => None,
            [one] => Some(json!({ "type": "function", "function": { "name": one } })),
            _ => Some(json!("required")),
        };
        let tools = tools.as_slice();
        let body = ChatRequest { model: &self.endpoint.model, messages, stream: true, stream_options: StreamOptions { include_usage: true }, temperature: self.temperature, tools, tool_choice, session_id: self.session_id.as_deref(), extra: &self.extra };
        // Ask for the usage in the final chunk (the transport records it).
        self.endpoint.call(Task::Llm, "LLM", "chat/completions").json(&body)?.stream().await
    }

    /// What a reply needs after `generate` returns (it outlives the borrow).
    fn shallow(&self) -> Self {
        Self { endpoint: self.endpoint.clone(), temperature: self.temperature, extra: self.extra.clone(), session_id: self.session_id.clone(), tools: self.tools.clone(), declarations: self.declarations.clone(), runner: self.runner.clone(), allow_local_tools: self.allow_local_tools }
    }
}

/// One reply in progress.
struct Run {
    llm: OpenAiLlm,
    messages: Vec<Value>,
    chunks: vesper_http::Chunks,
    lines: SseLines,
    ready: VecDeque<String>,
    rounds: usize,
    local: Option<Arc<dyn LocalTools>>,
    /// A local tool ended the reply.
    stopped: bool,
}

impl Run {
    /// The model called tools: run them, tell it the results, read on. After
    /// [`MAX_TOOL_ROUNDS`] it is no longer offered any, so it answers.
    // ponytail: tool results live for this reply only, not in the context engine's history
    async fn next_round(&mut self) -> anyhow::Result<()> {
        let calls = std::mem::take(&mut self.lines.calls);
        let declared: Vec<Value> = calls.values().map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } })).collect();
        self.messages.push(json!({ "role": "assistant", "content": std::mem::take(&mut self.lines.said), "tool_calls": declared }));
        for c in calls.values() {
            let result = match self.local.as_ref().and_then(|l| l.call(&c.name, &c.arguments)) {
                Some(outcome) => {
                    self.stopped |= outcome.stop;
                    outcome.result
                }
                None if c.name == "run_code" && self.llm.runner.is_some() => {
                    let code = serde_json::from_str::<Value>(&c.arguments).ok().and_then(|a| a["code"].as_str().map(str::to_string)).unwrap_or_default();
                    self.llm.runner.as_ref().expect("checked").run_code(&code, &self.llm.tools, self.local.clone()).await
                }
                None => crate::tools::call(&self.llm.tools, self.llm.runner.as_deref(), &c.name, &c.arguments, self.llm.allow_local_tools).await,
            };
            self.messages.push(json!({ "role": "tool", "tool_call_id": c.id, "content": result }));
        }
        if self.stopped {
            return Ok(());
        }
        self.rounds += 1;
        self.chunks = self.llm.request(&self.messages, self.rounds < MAX_TOOL_ROUNDS, self.local.as_ref()).await?;
        self.lines = SseLines::default();
        Ok(())
    }
}

/// How the LLM is told to use code mode.
const CODE_MODE: &str = "Run TypeScript (strict, type-checked before it runs) when a task needs several tool calls, a loop, a calculation, a fuzzy choice or the call's state: \
call `tools.<name>(args)` (each returns what the tool said), `decide(question, choices)` for a judgement, and read or set `state.<name>` (typed; a wrong type, an unknown name or a delete is refused; \
set it only to what the caller really said). Write the body of an async function and `return` what you need back; `console.log` output comes back too. \
For one simple lookup, call that tool directly instead. The API:";

#[async_trait]
impl ThinkingEngine for OpenAiLlm {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        self.reply(prompt, None).await
    }

    async fn generate_with(&self, prompt: &ChatPrompt, tools: Arc<dyn LocalTools>) -> anyhow::Result<TokenStream> {
        self.reply(prompt, Some(tools)).await
    }

    async fn run_tool(&self, name: &str, arguments: &str) -> anyhow::Result<String> {
        Ok(crate::tools::call(&self.tools, self.runner.as_deref(), name, arguments, self.allow_local_tools).await)
    }

    /// OpenAI's `response_format`: a JSON Schema the answer follows.
    async fn generate_json(&self, system: &str, parts: &[vesper::media::Part], schema: &Value) -> anyhow::Result<TokenStream> {
        let mut me = self.shallow();
        me.extra.insert("response_format".into(), json!({ "type": "json_schema", "json_schema": { "name": "answer", "strict": true, "schema": schema } }));
        me.reply_to(vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": content_parts(parts) })], None).await
    }

    /// Audio as `input_audio` (WAV) and pictures as `image_url` parts.
    async fn generate_parts(&self, system: &str, parts: &[vesper::media::Part]) -> anyhow::Result<TokenStream> {
        self.reply_to(vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": content_parts(parts) })], None).await
    }

    /// Providers with automatic prefix caching (OpenAI, DeepSeek, … — via
    /// OpenRouter, which routes the next request to the same provider) keep
    /// this prompt's prefix for the real request.
    async fn warm(&self, prompt: &ChatPrompt) -> anyhow::Result<()> {
        let body = WarmRequest { model: &self.endpoint.model, messages: messages(prompt), stream: false, max_tokens: 1, temperature: self.temperature, tools: &self.declarations, session_id: self.session_id.as_deref(), extra: &self.extra };
        self.endpoint.call(Task::Warm, "LLM warm-up", "chat/completions").json(&body)?.send().await?;
        Ok(())
    }
}

/// Chat message content: text, then each clip or picture where it was named.
pub(crate) fn content_parts(parts: &[vesper::media::Part]) -> Vec<Value> {
    use base64::Engine;
    use vesper::media::Part;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    parts.iter().map(|p| match p {
        Part::Text(t) => json!({ "type": "text", "text": t }),
        Part::Audio(wav) => json!({ "type": "input_audio", "input_audio": { "data": b64(wav), "format": "wav" } }),
        Part::Image(jpeg) => json!({ "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{}", b64(jpeg)) } }),
    }).collect()
}

/// `prompt` as chat messages: the system block first, then the turns.
fn messages(prompt: &ChatPrompt) -> Vec<Msg<'_>> {
    let mut out = Vec::with_capacity(prompt.messages.len() + 1);
    if !prompt.system.is_empty() {
        out.push(Msg { role: "system", content: &prompt.system });
    }
    out.extend(prompt.messages.iter().map(|m| Msg { role: m.role.as_str(), content: &m.content }));
    out
}

/// Incremental SSE `data:` parser. Buffers raw bytes and only decodes complete
/// lines, so a multi-byte character split across network chunks is never lost;
/// accepts both `\n` and `\r\n` line endings.
#[derive(Default)]
struct SseLines {
    buf: Vec<u8>,
    /// Tool calls so far, by index.
    calls: BTreeMap<usize, ToolCall>,
    /// The text so far (it goes back with the tool calls).
    said: String,
}

impl SseLines {
    /// Feed bytes; returns the content deltas completed by them.
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(nl) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&self.buf[start..start + nl]);
            start += nl + 1;
            let Some(data) = line.trim_end_matches('\r').strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            match serde_json::from_str::<StreamChunk>(data) {
                Ok(chunk) => {
                    for delta in chunk.choices.into_iter().map(|c| c.delta) {
                        for t in delta.tool_calls {
                            let call = self.calls.entry(t.index).or_default();
                            call.id.push_str(t.id.as_deref().unwrap_or_default());
                            if let Some(f) = t.function {
                                call.name.push_str(f.name.as_deref().unwrap_or_default());
                                call.arguments.push_str(f.arguments.as_deref().unwrap_or_default());
                            }
                        }
                        if let Some(text) = delta.content.filter(|c| !c.is_empty()) {
                            self.said.push_str(&text);
                            out.push(text);
                        }
                    }
                }
                Err(e) => tracing::debug!(target: "llm_openai", "skipping unparsable SSE line: {e}"),
            }
        }
        self.buf.drain(..start);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::SseLines;

    #[test]
    fn split_multibyte_and_crlf_are_handled() {
        let event = "data: {\"choices\":[{\"delta\":{\"content\":\"नमस्ते 👋\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        let bytes = event.as_bytes();
        let mut p = SseLines::default();
        let mut got = Vec::new();
        // Feed one byte at a time — every UTF-8 sequence gets split.
        for b in bytes {
            got.extend(p.push(std::slice::from_ref(b)));
        }
        assert_eq!(got, vec!["नमस्ते 👋".to_string()]);
    }

    /// A tool call in pieces: the tool runs, its result goes back, the answer is spoken.
    #[tokio::test]
    async fn a_tool_call_runs_and_the_reply_goes_on() {
        use super::*;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // One port serves both: the tool, then the LLM's two rounds.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            let mut llm_rounds = 0;
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (mut buf, mut n) = (vec![0u8; 65_536], 0);
                loop {
                    n += sock.read(&mut buf[n..]).await.unwrap();
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let Some(head) = text.find("\r\n\r\n") else { continue };
                    let len = text.to_lowercase().split("content-length:").nth(1).and_then(|l| l.split("\r\n").next()?.trim().parse::<usize>().ok()).unwrap_or(0);
                    if n >= head + 4 + len {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                log.lock().unwrap().push(text.clone());
                let body = if text.starts_with("POST /weather") {
                    r#"{"sky":"sunny"}"#.to_string()
                } else {
                    llm_rounds += 1;
                    if llm_rounds == 1 {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Let me look. \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"weather\",\"arguments\":\"{\\\"ci\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"ty\\\":\\\"Pune\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n".to_string()
                    } else {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"It is sunny.\"}}]}\n\ndata: [DONE]\n\n".to_string()
                    }
                };
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                sock.write_all(reply.as_bytes()).await.unwrap();
                sock.shutdown().await.ok();
            }
        });
        let tool = ToolSpec { name: "weather".into(), description: "The weather".into(), url: format!("http://{addr}/weather"), bearer_token: "tok".into(), ..Default::default() };
        let cfg = LlmConfig { base_url: format!("http://{addr}/v1"), model: "m".into(), tools: vec![tool], ..Default::default() };
        let mut llm = OpenAiLlm::new(&cfg, Http::untraced().unwrap()).unwrap();
        llm.allow_local_tools = true;
        let prompt = ChatPrompt { system: String::new(), messages: vec![vesper::traits::ChatMessage::user("Weather?")] };
        let tokens: Vec<String> = llm.generate(&prompt).await.unwrap().map(|t| t.unwrap()).collect().await;
        assert_eq!(tokens.concat(), "Let me look. It is sunny.");
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 3, "LLM, tool, LLM");
            assert!(seen[0].contains("\"tools\":[") && seen[0].contains("\"name\":\"weather\""), "the tool is offered");
            assert!(seen[1].contains("\"city\":\"Pune\"") && seen[1].to_lowercase().contains("authorization: bearer tok"), "the arguments and token reach the tool: {}", seen[1]);
            assert!(seen[2].contains("\"tool_call_id\":\"c1\"") && seen[2].contains("sunny") && seen[2].contains("\"tools\":["), "its result goes back");
        }

        // A private address is refused unless allowed (a tool in the user's settings).
        let reply = crate::tools::call(&llm.tools, None, "weather", "{}", false).await;
        assert!(reply.contains("not on the public internet"), "{reply}");
    }

    /// A mentioned variable: its tool is forced by name, runs in-process, and
    /// the reply follows without forcing; `stop` ends the reply there.
    #[tokio::test]
    async fn a_forced_local_tool_runs_then_the_reply_goes_on() {
        use super::*;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        struct Set {
            pending: AtomicBool,
            stop: bool,
        }
        impl LocalTools for Set {
            fn declarations(&self) -> Vec<Value> {
                vec![json!({ "type": "function", "function": { "name": "set_budget", "description": "d", "parameters": {} } })]
            }
            fn forced(&self) -> Vec<String> {
                if self.pending.load(Ordering::SeqCst) { vec!["set_budget".into()] } else { vec![] }
            }
            fn call(&self, name: &str, arguments: &str) -> Option<vesper::traits::ToolOutcome> {
                assert_eq!((name, arguments), ("set_budget", r#"{"value":5}"#));
                self.pending.store(false, Ordering::SeqCst);
                Some(vesper::traits::ToolOutcome { result: "stored-it".into(), stop: self.stop })
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (mut buf, mut n) = (vec![0u8; 65_536], 0);
                loop {
                    n += sock.read(&mut buf[n..]).await.unwrap();
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let Some(head) = text.find("\r\n\r\n") else { continue };
                    let len = text.to_lowercase().split("content-length:").nth(1).and_then(|l| l.split("\r\n").next()?.trim().parse::<usize>().ok()).unwrap_or(0);
                    if n >= head + 4 + len {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if text.contains("stored-it") {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Noted.\"}}]}\n\ndata: [DONE]\n\n".to_string()
                } else {
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"set_budget\",\"arguments\":\"{\\\"value\\\":5}\"}}]}}]}\n\ndata: [DONE]\n\n".to_string()
                };
                log.lock().unwrap().push(text);
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                sock.write_all(reply.as_bytes()).await.unwrap();
                sock.shutdown().await.ok();
            }
        });
        let cfg = LlmConfig { base_url: format!("http://{addr}/v1"), model: "m".into(), ..Default::default() };
        let llm = OpenAiLlm::new(&cfg, Http::untraced().unwrap()).unwrap();
        let prompt = ChatPrompt { system: String::new(), messages: vec![vesper::traits::ChatMessage::user("Five.")] };

        let tools = Arc::new(Set { pending: AtomicBool::new(true), stop: false });
        let tokens: Vec<String> = llm.generate_with(&prompt, tools).await.unwrap().map(|t| t.unwrap()).collect().await;
        assert_eq!(tokens.concat(), "Noted.");
        {
            let mut seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2, "forced round, then the reply");
            assert!(seen[0].contains(r#""tool_choice":{"function":{"name":"set_budget"},"type":"function"}"#), "forced by name: {}", seen[0]);
            assert!(!seen[1].contains("tool_choice") && seen[1].contains("\"tools\":["), "then free, tools still offered: {}", seen[1]);
            seen.clear();
        }

        let tools = Arc::new(Set { pending: AtomicBool::new(true), stop: true });
        let tokens: Vec<String> = llm.generate_with(&prompt, tools).await.unwrap().map(|t| t.unwrap()).collect().await;
        assert!(tokens.is_empty(), "a fixed reply comes next: the LLM says nothing");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
