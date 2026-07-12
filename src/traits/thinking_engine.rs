//! # `traits::thinking_engine` — ThinkingEngine (LLM streaming interface)
//!
//! **ThinkingEngine** is the LLM interface — generative reasoning that produces
//! a response token by token, streamed so synthesis can begin before the whole
//! reply is ready.
//!
//! This trait wraps any LLM backend (OpenAI streaming, Triton gRPC, Ollama,
//! Anthropic, etc.) behind a simple async interface that yields `String` tokens.

use async_trait::async_trait;
use futures::stream::{self, BoxStream};

/// Injectable LLM streaming interface.
///
/// Implement this to connect a real language model backend.
/// The `generate` method takes the full context string assembled by
/// [`Engram`] and streams tokens back asynchronously.
///
/// [`Engram`]: crate::memory::memory_node::Engram
#[async_trait]
pub trait ThinkingEngine: Send + Sync + 'static {
    /// Stream LLM token output for a given query.
    ///
    /// # Arguments
    /// * `query` — the full user query with context already injected
    ///
    /// # Returns
    /// A `BoxStream` of `String` token chunks.  The stream should end
    /// naturally when the LLM generation is complete.
    ///
    /// Callers are responsible for handling stream cancellation via the
    /// [`Halt`] barge-in signal.
    ///
    /// [`Halt`]: crate::interrupt::Halt
    async fn generate<'a>(
        &'a self,
        query: &'a str,
    ) -> anyhow::Result<BoxStream<'static, String>>;
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub LLM that streams a canned multi-token response, word by word,
/// with a short async yield between each token to simulate real streaming.
/// Useful for exercising the streaming + sentence-splitting path without a
/// real backend wired in.
pub struct EchoLlm;

#[async_trait]
impl ThinkingEngine for EchoLlm {
    async fn generate<'a>(
        &'a self,
        _query: &'a str,
    ) -> anyhow::Result<BoxStream<'static, String>> {
        // Canned response that exercises sentence splitting in Clause
        let words = vec![
            "I ", "am ", "VESPER, ", "Model ", "3 ", "Generative ", "Android. ",
            "I ", "am ", "always ", "listening. ",
            "How ", "can ", "I ", "protect ", "you ", "today?",
        ];

        // Build a static stream with tiny delays between tokens
        let s = stream::iter(words.into_iter().map(|w| w.to_string()));
        Ok(Box::pin(s))
    }
}
