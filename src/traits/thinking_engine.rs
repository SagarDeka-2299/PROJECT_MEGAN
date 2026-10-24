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

use async_trait::async_trait;
use futures::stream::{self, BoxStream};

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

    /// Get `prompt` (a prefix of the next request) into the provider's
    /// prompt cache ahead of time, so the real request's first token comes
    /// sooner. Best effort; a provider without a prompt cache does nothing.
    async fn warm(&self, _prompt: &ChatPrompt) -> anyhow::Result<()> {
        Ok(())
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
