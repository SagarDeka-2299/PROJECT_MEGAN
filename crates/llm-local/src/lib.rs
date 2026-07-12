//! # `llm-local` — on-device GGUF LLM backend (default: Gemma 4 E2B)
//!
//! Implements [`vesper::traits::ThinkingEngine`] via `llama-cpp-2`. The model
//! weights are **fetched at build time** into the shared models cache and
//! **mmap-loaded from disk at runtime** — they are never downloaded at runtime,
//! so a provider/repo change can only break a fresh build, never a running
//! binary. Ship the binary together with its `models/` dir (or set
//! `$VESPER_MODEL_DIR` / a config `model_path`).
//!
//! Build-time configurable: the `gemma-e2b` (default) / `gemma-e4b` features
//! select the variant; `metal` (default) enables Apple-Silicon GPU offload.

mod config;
mod engine;

pub use config::LocalLlmConfig;
pub use engine::LocalLlm;
