//! Engine — streaming GGUF inference via `llama-cpp-2`.
//!
//! The blocking llama.cpp decode loop runs on a `spawn_blocking` thread and
//! pushes decoded text pieces into an unbounded channel; the async side wraps
//! the receiver as the [`TokenStream`] the `ThinkingEngine` trait expects. A
//! decode failure is sent as a final `Err` item, so the core can tell a
//! truncated reply from a finished one. Dropping the stream (e.g. on barge-in)
//! closes the channel and the decode loop exits on the next `send`.

use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{AddBos, LlamaChatMessage, LlamaChatTemplate, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tracing::{info, warn};

use vesper::traits::{ChatPrompt, Role, ThinkingEngine, TokenStream};

use crate::config::LocalLlmConfig;

/// GGUF filename of the build-selected variant (baked by `build.rs`).
const GGUF_FILE: &str = match option_env!("LLM_LOCAL_GGUF_FILE") {
    Some(f) => f,
    None => "gemma-4-E2B-it-Q4_K_M.gguf",
};

/// llama.cpp requires a single global backend init for the process lifetime.
fn backend() -> anyhow::Result<&'static LlamaBackend> {
    static B: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    B.get_or_init(|| LlamaBackend::init().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| anyhow::anyhow!("llama.cpp backend init failed: {e}"))
}

pub struct LocalLlm {
    model: Arc<LlamaModel>,
    cfg: LocalLlmConfig,
    /// `<end_of_turn>` token id — a hard generation stop. Resolved once at load
    /// because some Gemma GGUFs don't flag it as an EOG/control token (it then
    /// renders as the literal text "<end_of_turn>" and the model runs past it).
    eot_id: Option<LlamaToken>,
    /// The chat template baked into the GGUF (Gemma, Llama, Qwen, … each ship
    /// their own). Resolved once at load and applied per turn so prompts are
    /// formatted the way THIS model expects — no hard-coded, model-specific
    /// template. `None` if the GGUF carries no template (we fall back to a
    /// hand-written Gemma format then).
    chat_template: Option<LlamaChatTemplate>,
}

/// Find a token by its exact surface form. Tries the tokenizer's special-token
/// parse first (one id), then falls back to a full-vocab scan against the
/// special-rendered piece — robust whether or not the GGUF marks it special.
fn find_special_token(model: &LlamaModel, text: &str) -> Option<LlamaToken> {
    if let Ok(v) = model.str_to_token(text, AddBos::Never) {
        if v.len() == 1 {
            return Some(v[0]);
        }
    }
    model
        .tokens(true)
        .find(|(_, piece)| piece.as_deref().map(|s| s == text).unwrap_or(false))
        .map(|(tok, _)| tok)
}

impl LocalLlm {
    pub fn new(cfg: &LocalLlmConfig) -> anyhow::Result<Self> {
        let override_path = if cfg.model_path.as_os_str().is_empty() {
            None
        } else {
            Some(cfg.model_path.as_path())
        };
        let path = vesper::resolve_model!(GGUF_FILE, override_path)?;
        info!(
            target: "llm_local",
            model = %path.display(),
            n_gpu_layers = cfg.n_gpu_layers,
            "loading Gemma GGUF"
        );

        let model_params = LlamaModelParams::default().with_n_gpu_layers(cfg.n_gpu_layers);
        let model = LlamaModel::load_from_file(backend()?, &path, &model_params)
            .map_err(|e| anyhow::anyhow!("loading GGUF {}: {e}", path.display()))?;

        let eot_id = find_special_token(&model, "<end_of_turn>");
        // Pull the model's own chat template out of the GGUF metadata once.
        let chat_template = model.chat_template(None).ok();
        info!(
            target: "llm_local",
            eot = ?eot_id,
            has_chat_template = chat_template.is_some(),
            "✅ model loaded"
        );
        Ok(Self {
            model: Arc::new(model),
            cfg: cfg.clone(),
            eot_id,
            chat_template,
        })
    }

    /// Render `prompt` with the model's own chat template when the GGUF carries
    /// one (Gemma, Llama, Qwen… all work unchanged), else a hand-written Gemma
    /// format. The system text is folded into the first user turn — portable,
    /// since not every template has a system role.
    fn format_prompt(&self, prompt: &ChatPrompt) -> String {
        let msgs = fold_system(prompt);
        if let Some(tmpl) = &self.chat_template {
            let chat: Vec<LlamaChatMessage> = msgs
                .iter()
                .filter_map(|(role, text)| LlamaChatMessage::new(role.as_str().to_string(), text.clone()).ok())
                .collect();
            if chat.len() == msgs.len() {
                if let Ok(s) = self.model.apply_chat_template(tmpl, &chat, true) {
                    return s;
                }
            }
        }
        gemma_fallback(&msgs)
    }
}

/// The prompt's turns with the system text prepended to the first user turn.
fn fold_system(prompt: &ChatPrompt) -> Vec<(Role, String)> {
    let mut msgs: Vec<(Role, String)> = prompt.messages.iter().map(|m| (m.role, m.content.clone())).collect();
    let system = prompt.system.trim();
    if !system.is_empty() {
        match msgs.iter_mut().find(|(r, _)| *r == Role::User) {
            Some((_, text)) => *text = format!("{system}\n\n{text}"),
            None => msgs.insert(0, (Role::User, system.to_string())),
        }
    }
    msgs
}

#[async_trait]
impl ThinkingEngine for LocalLlm {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let prompt = self.format_prompt(prompt);
        let model = self.model.clone();
        let (n_ctx, max_tokens, eot_id) = (self.cfg.n_ctx, self.cfg.max_tokens, self.eot_id);

        let (tx, rx) = mpsc::unbounded_channel::<anyhow::Result<String>>();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = run_generation(&model, &prompt, n_ctx, max_tokens, eot_id, &tx) {
                warn!(target: "llm_local", "generation failed: {e:#}");
                let _ = tx.send(Err(e));
            }
        });
        Ok(Box::pin(UnboundedReceiverStream::new(rx)))
    }
}

fn run_generation(
    model: &LlamaModel,
    prompt: &str,
    n_ctx: u32,
    max_tokens: i32,
    eot_id: Option<LlamaToken>,
    tx: &mpsc::UnboundedSender<anyhow::Result<String>>,
) -> anyhow::Result<()> {
    let n_ctx = n_ctx.max(256);
    let ctx_params = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(n_ctx));
    let mut ctx = model.new_context(backend()?, ctx_params)?;

    // Prefill batch size. llama.cpp's default logical batch (`n_batch`) is 512, so
    // we feed the prompt in chunks of this many tokens — a single oversized batch
    // (the old `LlamaBatch::new(512,1)` + add-all loop) overflowed and aborted
    // generation with "Insufficient Space of 512" once the composed context grew
    // past 512 tokens.
    const PREFILL_CHUNK: usize = 512;

    let mut tokens = model.str_to_token(prompt, AddBos::Always)?;

    // Context-length guard: reserve headroom for generation. If the prompt is too
    // long for `n_ctx - max_tokens`, drop the OLDEST tokens after BOS (keep the
    // BOS + tail, which holds the most recent conversation + current turn).
    let reserve = max_tokens.max(0) as usize;
    let prompt_budget = (n_ctx as usize).saturating_sub(reserve).max(2);
    if tokens.len() > prompt_budget {
        let drop = tokens.len() - prompt_budget;
        warn!(
            target: "llm_local",
            dropped = drop,
            kept = prompt_budget,
            "prompt exceeds context budget — trimming oldest tokens"
        );
        tokens.drain(1..=drop); // index 0 is BOS
    }

    let mut batch = LlamaBatch::new(PREFILL_CHUNK, 1);
    let last = tokens.len().saturating_sub(1);
    for chunk_start in (0..tokens.len()).step_by(PREFILL_CHUNK) {
        let chunk_end = (chunk_start + PREFILL_CHUNK).min(tokens.len());
        batch.clear();
        for (i, &token) in tokens.iter().enumerate().take(chunk_end).skip(chunk_start) {
            // Request logits only on the very last prompt token of the final chunk.
            batch.add(token, i as i32, &[0], i == last)?;
        }
        ctx.decode(&mut batch)?;
    }

    let mut n_cur = tokens.len() as i32;
    let mut sampler = LlamaSampler::chain_simple([LlamaSampler::dist(1234), LlamaSampler::greedy()]);
    let mut decoder = encoding_rs::UTF_8.new_decoder();
    let mut generated = 0i32;

    // Accumulated decoded text + how much we've already streamed out. We emit
    // incrementally but hold back a short tail so a turn marker spelled across
    // several tokens (e.g. `<`,`end`,`_`,`of`,`_`,`turn`,`>`) can be detected and
    // stripped before it leaks into the spoken reply.
    let mut acc = String::new();
    let mut emitted = 0usize;
    // One-time guard: skip a leaked leading role label ("assistant:"/"model:").
    let mut lead_done = false;

    while generated < max_tokens {
        let token = sampler.sample(&ctx, batch.n_tokens() - 1);
        sampler.accept(token);
        // Hard stops: the model's own EOG set plus the resolved `<end_of_turn>`
        // id (Gemma's turn boundary — some GGUFs don't mark it EOG).
        if model.is_eog_token(token) || Some(token) == eot_id {
            break;
        }

        // Render with `special = false` so true control tokens (`<eos>`, …) are
        // suppressed. Control tokens yield an empty/Err piece, which we skip.
        let piece = match model.token_to_piece_bytes(token, 32, false, None) {
            Ok(bytes) => {
                let mut s = String::with_capacity(16);
                let _ = decoder.decode_to_string(&bytes, &mut s, false);
                s
            }
            Err(_) => String::new(),
        };
        acc.push_str(&piece);

        // One-time leading role-label strip. Decide once we have enough text;
        // until then hold emission (the label may span several tokens).
        if !lead_done {
            match scan_leading_label(&acc) {
                LeadScan::Strip(n) => { emitted = emitted.max(n); lead_done = true; }
                LeadScan::None => lead_done = true,
                LeadScan::Maybe => {} // wait for more tokens before emitting
            }
        }

        // If a turn marker has formed anywhere in the accumulated text, emit the
        // clean prefix up to it and stop — the model is starting a new turn.
        if let Some(cut) = marker_cut(&acc) {
            if lead_done && cut > emitted {
                let _ = tx.send(Ok(acc[emitted..cut].to_string()));
            }
            break;
        }
        // Otherwise stream out everything except a possibly-partial trailing
        // marker (an unclosed `<…`) — but only once the leading label is resolved.
        if lead_done {
            let safe = acc.len() - holdback(&acc);
            if safe > emitted {
                let chunk = acc[emitted..safe].to_string();
                emitted = safe;
                if tx.send(Ok(chunk)).is_err() {
                    break; // receiver dropped (barge-in / caller gone)
                }
            }
        }

        batch.clear();
        batch.add(token, n_cur, &[0], true)?;
        n_cur += 1;
        generated += 1;
        ctx.decode(&mut batch)?;
    }

    // Flush any held-back tail (stopped on EOG / hit max_tokens), trimming a
    // marker if one was forming. Resolve a still-pending leading label first.
    if !lead_done {
        if let LeadScan::Strip(n) = scan_leading_label(&acc) {
            emitted = emitted.max(n);
        }
    }
    let end = marker_cut(&acc).unwrap_or(acc.len());
    if end > emitted {
        let _ = tx.send(Ok(acc[emitted..end].to_string()));
    }
    Ok(())
}

/// Turn-boundary markers Gemma emits at the end of a reply. We match the inner
/// text so both `<…>` and `</…>` spellings are caught regardless of how the
/// tokenizer splits them across pieces.
const STOP_MARKERS: [&str; 2] = ["start_of_turn", "end_of_turn"];

/// Byte index at which a turn marker begins in `s` (backing up to the opening
/// `<`), or `None` if none is present.
fn marker_cut(s: &str) -> Option<usize> {
    STOP_MARKERS
        .iter()
        .filter_map(|m| s.find(m).map(|i| s[..i].rfind('<').unwrap_or(i)))
        .min()
}

/// Hand-written Gemma multi-turn template — the fallback used only when the GGUF
/// carries no chat template of its own (`apply_chat_template` is preferred).
fn gemma_fallback(msgs: &[(Role, String)]) -> String {
    let mut out = String::new();
    for (role, text) in msgs {
        out.push_str("<start_of_turn>");
        out.push_str(if *role == Role::User { "user" } else { "model" });
        out.push('\n');
        out.push_str(text);
        out.push_str("<end_of_turn>\n");
    }
    out.push_str("<start_of_turn>model\n");
    out
}

/// Result of scanning the start of generated output for a leaked role label.
enum LeadScan {
    /// A label is present — skip to this byte offset before emitting.
    Strip(usize),
    /// No label — emit normally.
    None,
    /// Undecidable yet (the label may be forming across tokens) — wait.
    Maybe,
}

/// Detect a leaked leading role label (`assistant:` / `model:`, case-insensitive)
/// at the start of `acc`, ignoring leading whitespace. Even with a correct chat
/// template, small models occasionally echo the role prefix from the conversation
/// transcript; this strips exactly that, once, without touching later text.
fn scan_leading_label(acc: &str) -> LeadScan {
    let trimmed = acc.trim_start();
    if trimmed.is_empty() {
        return LeadScan::Maybe;
    }
    let ws = acc.len() - trimmed.len();
    let lower = trimmed.to_ascii_lowercase();
    for label in ["assistant:", "model:"] {
        if lower.starts_with(label) {
            let mut end = ws + label.len();
            while acc.as_bytes().get(end) == Some(&b' ') {
                end += 1;
            }
            return LeadScan::Strip(end);
        }
        if label.starts_with(lower.as_str()) {
            // `trimmed` is a strict prefix of a label → it may still be forming.
            return LeadScan::Maybe;
        }
    }
    LeadScan::None
}

/// Trailing bytes to withhold because they might be the start of a marker —
/// an unclosed `<…` shorter than the longest marker spelling.
fn holdback(s: &str) -> usize {
    if let Some(lt) = s.rfind('<') {
        let tail = &s[lt..];
        if !tail.contains('>') && tail.len() < "</start_of_turn>".len() {
            return tail.len();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    #[test]
    fn marker_cut_finds_split_markers() {
        // Spelled out across tokens (the real Gemma behaviour we observed).
        assert_eq!(marker_cut("hello<end_of_turn>"), Some(5));
        assert_eq!(marker_cut("hi</start_of_turn>"), Some(2));
        // Clean text never cuts.
        assert_eq!(marker_cut("just a normal reply."), None);
        // Bare angle brackets in ordinary text are not markers.
        assert_eq!(marker_cut("3 < 5 and 5 > 3"), None);
    }

    #[test]
    fn holdback_withholds_partial_marker_only() {
        assert_eq!(holdback("hello"), 0); // no '<'
        assert_eq!(holdback("hello<end"), 4); // unclosed, could be a marker
        assert_eq!(holdback("a<b>c"), 0); // closed angle, flush it
        // An overlong unclosed run can't be a marker — flush it.
        assert_eq!(holdback("x<this_is_way_too_long_to_be_a_marker"), 0);
    }

    #[test]
    fn system_folds_into_first_user_turn() {
        use vesper::traits::ChatMessage;
        let p = ChatPrompt {
            system: "You are VESPER.".into(),
            messages: vec![ChatMessage::user("Hi"), ChatMessage::assistant("Hello."), ChatMessage::user("Name?")],
        };
        let msgs = fold_system(&p);
        assert_eq!(msgs[0], (Role::User, "You are VESPER.\n\nHi".to_string()));
        let rendered = gemma_fallback(&msgs);
        assert!(rendered.starts_with("<start_of_turn>user\nYou are VESPER."));
        assert!(rendered.ends_with("<start_of_turn>model\n"));
    }

    /// Regression for the "Insufficient Space of 512" batch overflow. Loads the
    /// real GGUF: `cargo test -p llm-local -- --ignored`.
    #[tokio::test]
    #[ignore = "loads the real Gemma GGUF; run with --ignored"]
    async fn long_prompt_streams_tokens() {
        let cfg = LocalLlmConfig::default();
        let llm = match LocalLlm::new(&cfg) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("skipping: model unavailable ({e:#})");
                return;
            }
        };

        // Long context (well over the 512-token prefill chunk) that still asks
        // for a short answer, so the model stops quickly on <end_of_turn>.
        let long = format!(
            "{}\n\nNow reply with the single word: hello",
            "This is filler context. ".repeat(200)
        );

        let mut stream = llm.generate(&ChatPrompt::single("", long)).await.expect("generate");
        let mut got = String::new();
        let mut count = 0usize;
        while let Some(piece) = stream.next().await {
            got.push_str(&piece.expect("mid-stream error"));
            count += 1;
        }

        // Bug A: a >512-token prompt must produce output (not abort on overflow).
        assert!(!got.is_empty(), "long prompt produced no tokens");
        // Stop/leak fix: control tokens must never reach the spoken text, and the
        // model must stop on <end_of_turn> rather than running to max_tokens.
        assert!(!got.contains("start_of_turn"), "leaked control token: {got:?}");
        assert!(!got.contains("end_of_turn"), "leaked control token: {got:?}");
        assert!(count < 512, "did not stop on <end_of_turn> (got {count} tokens)");
    }
}
