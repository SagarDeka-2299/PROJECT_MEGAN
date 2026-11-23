//! # `openai-compat` — every API task over one standard
//!
//! VESPER's non-VAD tasks all speak the **OpenAI-compatible** HTTP API, so any
//! provider that implements it plugs in by `base_url` — OpenAI, Groq,
//! OpenRouter, Together, Fireworks, Gemini's `/v1beta/openai`, and self-hosted
//! servers (vLLM, llama.cpp, Ollama, speaches, Kokoro-FastAPI…).
//!
//! | Type | Core trait | Endpoint |
//! |---|---|---|
//! | [`OpenAiStt`] | `SpeechDecoder` | `POST /audio/transcriptions` |
//! | [`OpenAiJudge`] | `TurnJudge`, `AnswerCheck` | `POST /chat/completions` (small, fast model) |
//! | [`DecisionJudge`] | `TurnJudge`, `AnswerCheck` | OpenRouter `POST /api/alpha/decisions` (decision models, e.g. Jev) |
//! | [`OpenAiLlm`] | `ThinkingEngine` | `POST /chat/completions` (streaming) |
//! | [`OpenAiTts`] | `SpeechSynth` | `POST /audio/speech` (raw PCM) |
//! | [`OpenAiEmbedder`] | `Embedder` | `POST /embeddings` (semantic cache) |
//!
//! All share one [`Endpoint`] shape and one error policy: network
//! failures and HTTP 408/429/5xx are transient (retried / failed over by the
//! core), everything else is permanent. Deadlines live in the core.

mod decide;
mod embed;
mod endpoint;
mod judge;
mod llm;
mod stt;
mod tools;
mod tts;

pub use decide::DecisionJudge;

/// Call one of `tools` as a flow or the LLM would (public internet only).
pub async fn call_tool(tools: &[vesper::traits::ToolSpec], runner: Option<&dyn vesper::traits::ToolRunner>, name: &str, arguments: &str) -> String {
    tools::call(tools, runner, name, arguments, false).await
}
pub use embed::{EmbedConfig, OpenAiEmbedder};
pub use endpoint::Endpoint;
pub use judge::{default_fillers, JudgeConfig, OpenAiJudge};
pub use llm::{Extra, LlmConfig, OpenAiLlm};
pub use stt::{OpenAiStt, SttConfig};
pub use tts::{OpenAiTts, TtsConfig};
