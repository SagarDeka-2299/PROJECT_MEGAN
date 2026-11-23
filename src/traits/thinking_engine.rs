//! # `traits::thinking_engine` — ThinkingEngine (LLM streaming interface)
//!
//! **ThinkingEngine** is the LLM interface — generative reasoning that produces
//! a response token by token, streamed so synthesis can begin before the whole
//! reply is ready.
//!
//! Engines are **stateless**: every call receives the full, structured
//! [`ChatPrompt`] (system text + ordered turns) composed by
//! [`Engram`](crate::memory::memory_node::EngramHandle). Conversation history,
//! the system prompt and summarisation all live in the context engine — never
//! inside a backend — so every provider sees the exact same context and a
//! fallback provider can take over mid-conversation.

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::{self, BoxStream};

/// A tool the LLM (and a flow) can call. `kind`:
/// - `http` (or empty): an endpoint; its arguments go as the JSON body (POST)
///   or as the query (GET), and the reply goes back to the LLM.
/// - `a2a`: another AI agent (Agent2Agent protocol, JSON-RPC `message/send`
///   to `url`), asked its `question`.
/// - `code`: TypeScript defining `run(args)`, run on Deno in a sandbox by a [`ToolRunner`].
/// - `mcp`: `mcp_tool` on the MCP server `server`, through a [`ToolRunner`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolSpec {
    pub enabled: bool,
    pub name: String,
    /// When to use it and what it returns: the LLM chooses by this.
    pub description: String,
    /// Its arguments, as a JSON Schema.
    pub parameters: String,
    pub url: String,
    /// `POST` or `GET`.
    pub method: String,
    /// Sent as `Authorization: Bearer …` (may be empty).
    pub bearer_token: String,
    /// `http` (empty means it too), `a2a`, `code` or `mcp`.
    pub kind: String,
    /// `code`, written freely (older Python tools, no longer run): kept so they can be rewritten.
    pub code: String,
    /// `code`, the guided way (when `code` is empty): the `# /// script` block
    /// and imports, and the body of `run(args: Args)` (it sets `result`). The
    /// arguments' interface, the function head and the doc comment come from
    /// the tool's own parameters and description.
    pub imports: String,
    pub body: String,
    /// Answer with a task id at once and run on; the result reaches the call
    /// as an event (needs a [`ToolRunner`]).
    pub background: bool,
    /// `background`: `queue` (after the current answer) or `interrupt`.
    pub on_done: String,
    /// `code`: the longest it may run, in seconds (0: 30, or 600 in the background).
    pub timeout_s: u32,
    /// `mcp`: the server's name, and the tool's name there.
    pub server: String,
    pub mcp_tool: String,
}

impl Default for ToolSpec {
    fn default() -> Self {
        Self {
            enabled: true,
            name: String::new(),
            description: String::new(),
            parameters: r#"{"type":"object","properties":{}}"#.into(),
            url: String::new(),
            method: "POST".into(),
            bearer_token: String::new(),
            kind: String::new(),
            code: String::new(),
            imports: String::new(),
            body: String::new(),
            background: false,
            on_done: String::new(),
            timeout_s: 0,
            server: String::new(),
            mcp_tool: String::new(),
        }
    }
}

impl ToolSpec {
    /// An agent asked over A2A, not a plain HTTP endpoint.
    pub fn is_agent(&self) -> bool {
        self.kind == "a2a"
    }

    /// What is wrong with it, if anything.
    pub fn check(&self) -> Result<(), String> {
        let n = &self.name;
        if n.is_empty() || n.len() > 64 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(format!("tool `{n}`: a name is 1 to 64 letters, digits, _ or -"));
        }
        if !self.description.chars().any(|c| !c.is_whitespace()) {
            return Err(format!("tool `{n}`: it needs a description (the LLM chooses by it)"));
        }
        match self.kind.as_str() {
            "" | "http" => {
                if !matches!(self.method.as_str(), "POST" | "GET") {
                    return Err(format!("tool `{n}`: method must be POST or GET"));
                }
                if !(self.url.starts_with("https://") || self.url.starts_with("http://")) {
                    return Err(format!("tool `{n}`: the URL must start with http:// or https://"));
                }
            }
            "code" => {
                if self.code.trim().is_empty() {
                    if !self.body.contains("result") {
                        return Err(format!("tool `{n}`: its body must set `result` (what goes back)"));
                    }
                } else if !self.code.contains("def run(") {
                    return Err(format!("tool `{n}`: its code must define `def run(args)` (or `async def run(args)`)"));
                }
            }
            "a2a" => {
                if self.method != "POST" {
                    return Err(format!("tool `{n}`: an A2A agent is asked with POST"));
                }
                if !(self.url.starts_with("https://") || self.url.starts_with("http://")) {
                    return Err(format!("tool `{n}`: the URL must start with http:// or https://"));
                }
            }
            "mcp" => {
                if self.server.trim().is_empty() || self.mcp_tool.trim().is_empty() {
                    return Err(format!("tool `{n}`: an MCP tool needs its server and its name there"));
                }
            }
            k => return Err(format!("tool `{n}`: no kind of tool `{k}` (http, a2a, code or mcp)")),
        }
        if !matches!(self.on_done.as_str(), "" | "queue" | "interrupt") {
            return Err(format!("tool `{n}`: when done, `queue` or `interrupt`"));
        }
        match serde_json::from_str::<serde_json::Value>(&self.parameters) {
            Ok(v) if v.is_object() => Ok(()),
            _ => Err(format!("tool `{n}`: parameters must be a JSON Schema object")),
        }
    }
}

impl ToolSpec {
    /// An HTTP endpoint (the LLM client calls it itself, unless in the background).
    pub fn is_http(&self) -> bool {
        matches!(self.kind.as_str(), "" | "http")
    }
}

/// An MCP server whose tools VESPER can call: remote (`url`, `token`) or a
/// local command VESPER starts (`command`, `args`, `env` as `KEY=VALUE`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServer {
    pub enabled: bool,
    pub name: String,
    pub url: String,
    pub token: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<String>,
}

impl McpServer {
    pub fn check(&self) -> Result<(), String> {
        let n = &self.name;
        if n.is_empty() || n.len() > 40 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(format!("MCP server `{n}`: a name is 1 to 40 letters, digits, _ or -"));
        }
        match (self.url.trim().is_empty(), self.command.trim().is_empty()) {
            (false, true) if self.url.starts_with("https://") || self.url.starts_with("http://") => Ok(()),
            (false, true) => Err(format!("MCP server `{n}`: the URL must start with http:// or https://")),
            (true, false) => Ok(()),
            _ => Err(format!("MCP server `{n}`: give a URL (remote) or a command (local), not both")),
        }
    }
}

/// Runs the tools that are not HTTP endpoints (`code`, `mcp`).
#[async_trait]
pub trait ToolRunner: Send + Sync + 'static {
    /// Run `tool` with `arguments` (JSON); the text that goes back.
    async fn run(&self, tool: &ToolSpec, arguments: &str) -> anyhow::Result<String>;

    /// Code mode: the typed TypeScript API the LLM's code may use (`tools`,
    /// `state`, `decide`), offered with a `run_code` tool. `None`: no code mode.
    fn code_api(&self, tools: &[ToolSpec], local: Option<&Arc<dyn LocalTools>>) -> Option<String> {
        let _ = (tools, local);
        None
    }

    /// Run the LLM's TypeScript against [`Self::code_api`]; what goes back
    /// (its output, or why it did not run).
    async fn run_code(&self, code: &str, tools: &[ToolSpec], local: Option<Arc<dyn LocalTools>>) -> String {
        let _ = (code, tools, local);
        "code mode is not available here".into()
    }
}

/// What a tool the application runs itself said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    /// Goes back to the LLM.
    pub result: String,
    /// The reply ends here: the application says what comes next.
    pub stop: bool,
}

/// Tools for one reply that run in-process, not over HTTP.
pub trait LocalTools: Send + Sync + 'static {
    /// As the chat API wants them.
    fn declarations(&self) -> Vec<serde_json::Value>;
    /// The tools that must be called before the reply goes on.
    fn forced(&self) -> Vec<String>;
    /// Run `name`; `None` when it is not one of these.
    fn call(&self, name: &str, arguments: &str) -> Option<ToolOutcome>;

    /// The values they set, as they are now (`name → value`, `null` when not
    /// known): what code mode's `state` reads.
    fn values(&self) -> Option<serde_json::Value> {
        None
    }
}

/// The enabled tools in words (`@tools`).
pub fn tools_guide(tools: &[ToolSpec]) -> String {
    tools.iter().filter(|t| t.enabled).map(|t| format!("- {}: {}", t.name, t.description.trim())).collect::<Vec<_>>().join("\n")
}

/// Speaker of one [`ChatMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    /// The wire name used by chat-completion APIs (`"user"` / `"assistant"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

/// One conversation turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: Role::User, content: content.into() }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: Role::Assistant, content: content.into() }
    }
}

/// The complete, provider-agnostic input for one generation.
///
/// * `system` — everything that is not a turn: directives, system prompt,
///   memory blocks, rolling summary. May be empty.
/// * `messages` — oldest-first turns; the last one is the turn to answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatPrompt {
    pub system: String,
    pub messages: Vec<ChatMessage>,
}

impl ChatPrompt {
    /// A single-turn prompt (used by one-shot jobs like summarisation).
    pub fn single(system: impl Into<String>, user: impl Into<String>) -> Self {
        Self { system: system.into(), messages: vec![ChatMessage::user(user)] }
    }
}

/// Streamed tokens. An `Err` item means the generation broke mid-stream (the
/// consumer can tell truncation from completion); the stream ends after it.
pub type TokenStream = BoxStream<'static, anyhow::Result<String>>;

/// Injectable LLM streaming interface.
#[async_trait]
pub trait ThinkingEngine: Send + Sync + 'static {
    /// Open a token stream for `prompt`.
    ///
    /// `Err` here means the request could not start (auth, connect, HTTP
    /// status). Mark retry-safe failures with [`crate::error::transient`].
    /// Dropping the returned stream must cancel the generation.
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream>;

    /// [`Self::generate`] with `tools` offered too. A backend without tool
    /// calls ignores them (nothing is forced then).
    async fn generate_with(&self, prompt: &ChatPrompt, tools: std::sync::Arc<dyn LocalTools>) -> anyhow::Result<TokenStream> {
        let _ = tools;
        self.generate(prompt).await
    }

    /// Run the configured tool `name` directly, not through the model: its
    /// reply, failures included.
    async fn run_tool(&self, name: &str, arguments: &str) -> anyhow::Result<String> {
        let _ = arguments;
        anyhow::bail!("no tool named {name} here")
    }

    /// Get `prompt` (a prefix of the next request) into the provider's
    /// prompt cache ahead of time, so the real request's first token comes
    /// sooner. Best effort; a provider without a prompt cache does nothing.
    async fn warm(&self, _prompt: &ChatPrompt) -> anyhow::Result<()> {
        Ok(())
    }

    /// [`Self::generate_parts`], answered as JSON in `schema` (JSON Schema).
    async fn generate_json(&self, system: &str, parts: &[crate::media::Part], schema: &serde_json::Value) -> anyhow::Result<TokenStream> {
        let _ = (system, parts, schema);
        anyhow::bail!("this LLM's client can't give structured answers")
    }

    /// One user message of text, audio and pictures, after `system`. By
    /// default only text: a model that can't hear or see says so.
    async fn generate_parts(&self, system: &str, parts: &[crate::media::Part]) -> anyhow::Result<TokenStream> {
        anyhow::ensure!(parts.iter().all(crate::media::Part::is_text), "this LLM's client can't send audio or pictures");
        self.generate(&ChatPrompt::single(system, crate::media::text_of(parts))).await
    }
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub LLM that streams a canned multi-token response, word by word.
/// Exercises the streaming + sentence-splitting path without a real backend.
pub struct EchoLlm;

#[async_trait]
impl ThinkingEngine for EchoLlm {
    async fn generate(&self, _prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let words = [
            "I ", "am ", "VESPER, ", "your ", "voice ", "assistant. ",
            "I ", "am ", "always ", "listening. ",
            "How ", "can ", "I ", "help ", "you ", "today?",
        ];
        Ok(Box::pin(stream::iter(words.into_iter().map(|w| Ok(w.to_string())))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_is_an_http_endpoint_or_an_agent() {
        let http = ToolSpec { name: "weather".into(), description: "The weather".into(), url: "https://example.com/w".into(), ..Default::default() };
        assert!(http.check().is_ok() && !http.is_agent());
        let old: ToolSpec = serde_json::from_str(r#"{"name":"weather","description":"The weather","url":"https://example.com/w","method":"GET"}"#).unwrap();
        assert_eq!((old.kind.as_str(), old.enabled), ("", true), "saved before kinds: an HTTP tool");
        assert!(serde_json::from_str::<ToolSpec>(r#"{"name":"x","kinds":"a2a"}"#).is_err(), "unknown fields are still refused");
        let agent = ToolSpec { kind: "a2a".into(), ..http.clone() };
        assert!(agent.check().is_ok() && agent.is_agent());
        assert!(ToolSpec { method: "GET".into(), ..agent }.check().unwrap_err().contains("POST"));
        assert!(ToolSpec { kind: "http".into(), ..http.clone() }.check().is_ok());
        assert!(ToolSpec { kind: "grpc".into(), ..http }.check().unwrap_err().contains("kind"));
    }
}
