//! Engine — streaming GGUF inference via `llama-cpp-2`.
//!
//! The blocking llama.cpp decode loop runs on a `spawn_blocking` thread and
//! pushes decoded text pieces into an unbounded channel; the async side wraps
//! the receiver as the `BoxStream<String>` the `ThinkingEngine` trait expects.
//! Dropping the stream (e.g. on barge-in) closes the channel and the decode
//! loop exits on the next `send`.

use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use futures::stream::BoxStream;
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

use vesper::traits::ThinkingEngine;

use crate::config::LocalLlmConfig;

/// Build-time-baked models dir + GGUF filename (set by `build.rs`; empty/default
/// if the fetch was skipped).
const BAKED_DIR: &str = match option_env!("LLM_LOCAL_MODELS_DIR") {
    Some(d) => d,
    None => "",
};
const GGUF_FILE: &str = match option_env!("LLM_LOCAL_GGUF_FILE") {
    Some(f) => f,
    None => "gemma-4-E2B-it-Q4_K_M.gguf",
};

/// llama.cpp requires a single global backend init for the process lifetime.
fn backend() -> &'static LlamaBackend {
    static B: OnceLock<LlamaBackend> = OnceLock::new();
    B.get_or_init(|| LlamaBackend::init().expect("llama.cpp backend init failed"))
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
        let path = vesper::model_path::resolve(GGUF_FILE, override_path, BAKED_DIR)?;
        info!(
            target: "llm_local",
            model = %path.display(),
            n_gpu_layers = cfg.n_gpu_layers,
            "loading Gemma GGUF"
        );

        let model_params = LlamaModelParams::default().with_n_gpu_layers(cfg.n_gpu_layers);
        let model = LlamaModel::load_from_file(backend(), &path, &model_params)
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

    /// Build the prompt for `ctx` using the model's own chat template when the
    /// GGUF carries one, otherwise a hand-written Gemma fallback. The composed
    /// context is parsed into ordered user/assistant turns (directives folded
    /// into the first user turn) so the formatting matches what the model was
    /// trained on — Gemma, Llama, Qwen, etc. all work without code changes.
    fn format_prompt(&self, ctx: &str) -> String {
        let msgs = parse_messages(ctx);
        if msgs.is_empty() {
            return gemma_fallback(&[ChatMsg { user: true, text: ctx.trim().to_string() }]);
        }
        if let Some(tmpl) = &self.chat_template {
            let chat: Vec<LlamaChatMessage> = msgs
                .iter()
                .filter_map(|m| {
                    LlamaChatMessage::new(
                        if m.user { "user" } else { "assistant" }.to_string(),
                        m.text.clone(),
                    )
                    .ok()
                })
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

#[async_trait]
impl ThinkingEngine for LocalLlm {
    async fn generate<'a>(
        &'a self,
        query: &'a str,
    ) -> anyhow::Result<BoxStream<'static, String>> {
        // `oracle` hands us the XML-tagged composed prompt (directives + history
        // + a <tools> schema block + the current turn). Big cloud models parse
        // that fine, but the small local model, fed one giant labelled blob,
        // ignores the history and echoes "assistant:". Re-render it as a proper
        // multi-turn chat using the MODEL'S OWN template (works for any GGUF),
        // which fixes both memory use and the role leak.
        let prompt = self.format_prompt(query);
        let model = self.model.clone();
        let n_ctx = self.cfg.n_ctx;
        let max_tokens = self.cfg.max_tokens;
        let eot_id = self.eot_id;

        let (tx, rx) = mpsc::unbounded_channel::<String>();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = run_generation(&model, &prompt, n_ctx, max_tokens, eot_id, &tx) {
                warn!(target: "llm_local", error = %format!("{e:#}"), "generation failed");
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
    tx: &mpsc::UnboundedSender<String>,
) -> anyhow::Result<()> {
    let n_ctx = n_ctx.max(256);
    let ctx_params = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(n_ctx));
    let mut ctx = model.new_context(backend(), ctx_params)?;

    // Prefill batch size. llama.cpp's default logical batch (`n_batch`) is 512, so
    // we feed the prompt in chunks of this many tokens — a single oversized batch
    // (the old `LlamaBatch::new(512,1)` + add-all loop) overflowed and aborted
    // generation with "Insufficient Space of 512" once the composed context grew
    // past 512 tokens.
    const PREFILL_CHUNK: usize = 512;

    let mut tokens = model.str_to_token(prompt, AddBos::Always)?;

    // Context-length guard: reserve headroom for generation. If the prompt is too
    // long for `n_ctx - max_tokens`, drop the OLDEST tokens (keep the BOS + tail,
    // which holds the most recent conversation + current turn). Always keep at
    // least one token.
    let reserve = max_tokens.max(0) as usize;
    let prompt_budget = (n_ctx as usize).saturating_sub(reserve).max(1);
    if tokens.len() > prompt_budget {
        let drop = tokens.len() - prompt_budget;
        warn!(
            target: "llm_local",
            dropped = drop,
            kept = prompt_budget,
            "prompt exceeds context budget — trimming oldest tokens"
        );
        tokens.drain(0..drop);
    }

    let mut batch = LlamaBatch::new(PREFILL_CHUNK, 1);
    let last = tokens.len().saturating_sub(1);
    for chunk_start in (0..tokens.len()).step_by(PREFILL_CHUNK) {
        let chunk_end = (chunk_start + PREFILL_CHUNK).min(tokens.len());
        batch.clear();
        for i in chunk_start..chunk_end {
            // Request logits only on the very last prompt token of the final chunk.
            batch.add(tokens[i], i as i32, &[0], i == last)?;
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
        if std::env::var("LLM_LOCAL_DEBUG_TOKENS").is_ok() {
            let p = model.token_to_piece_bytes(token, 64, true, None).unwrap_or_default();
            eprintln!(
                "DBG tok id={} eog={} eot={:?} piece={:?}",
                token.0,
                model.is_eog_token(token),
                eot_id.map(|t| t.0),
                String::from_utf8_lossy(&p)
            );
        }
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
                let _ = tx.send(acc[emitted..cut].to_string());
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
                if tx.send(chunk).is_err() {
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
        let _ = tx.send(acc[emitted..end].to_string());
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

/// Flatten the composed XML context into a plain prompt a small instruction-
/// tuned model can follow. Drops the entire `<tools>…</tools>` block (the local
/// model has no tool-calling) and strips standalone XML section tags
/// (`<directives>`, `<conversation>`, `<current_turn>`, …), keeping their inner
/// text. The result is natural `directives… / user: … / assistant: …` lines.
///
/// Confirmed necessary empirically: fed the raw XML, Gemma E2B echoes the
/// question ("Where am I from?"); fed the flattened text it answers it. A prompt
/// with no XML tags passes through unchanged (a few blank lines aside).
fn flatten_context(ctx: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut in_tools = false;
    for line in ctx.lines() {
        let t = line.trim();
        if t == "<tools>" {
            in_tools = true;
            continue;
        }
        if t == "</tools>" {
            in_tools = false;
            continue;
        }
        if in_tools || is_xml_tag_line(t) {
            continue;
        }
        kept.push(line);
    }
    // Collapse runs of blank lines (left by stripped tags) to a single blank.
    let mut out = String::new();
    let mut blanks = 0usize;
    for line in kept {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

/// One chat message parsed out of the composed context.
struct ChatMsg {
    user: bool,
    text: String,
}

/// Parse the (flattened) composed context into ordered user/assistant messages.
/// `compose` renders turns as `user: …` / `assistant: …` lines; any leading
/// non-role text (directives, rolling summary, memory blocks) is folded into the
/// first user message as a system preamble — a portable choice, since not every
/// chat template supports a separate system role. `<tools>` and XML tags are
/// dropped first via [`flatten_context`].
fn parse_messages(ctx: &str) -> Vec<ChatMsg> {
    let flat = flatten_context(ctx);
    let mut preamble: Vec<&str> = Vec::new();
    let mut msgs: Vec<ChatMsg> = Vec::new();
    let mut seen_role = false;
    for line in flat.lines() {
        let lt = line.trim_start();
        let parsed = lt
            .strip_prefix("user:")
            .map(|r| (true, r))
            .or_else(|| lt.strip_prefix("assistant:").map(|r| (false, r)));
        match parsed {
            Some((user, rest)) => {
                seen_role = true;
                msgs.push(ChatMsg { user, text: rest.trim_start().to_string() });
            }
            None if seen_role => {
                // Continuation of the previous turn's text (multi-line content).
                if !line.trim().is_empty() {
                    if let Some(last) = msgs.last_mut() {
                        last.text.push('\n');
                        last.text.push_str(line.trim_end());
                    }
                }
            }
            None => preamble.push(line),
        }
    }
    let preamble = preamble.join("\n").trim().to_string();
    if !preamble.is_empty() {
        match msgs.iter_mut().find(|m| m.user) {
            Some(first_user) => first_user.text = format!("{preamble}\n\n{}", first_user.text),
            None => msgs.insert(0, ChatMsg { user: true, text: preamble }),
        }
    }
    msgs
}

/// Hand-written Gemma multi-turn template — the fallback used only when the GGUF
/// carries no chat template of its own (`apply_chat_template` is preferred).
fn gemma_fallback(msgs: &[ChatMsg]) -> String {
    let mut out = String::new();
    for m in msgs {
        out.push_str("<start_of_turn>");
        out.push_str(if m.user { "user" } else { "model" });
        out.push('\n');
        out.push_str(&m.text);
        out.push_str("<end_of_turn>\n");
    }
    out.push_str("<start_of_turn>model\n");
    out
}

/// True if the whole trimmed line is a single XML tag like `<directives>` or
/// `</current_turn>` — `<`, optional `/`, ASCII word chars, `>`, nothing else.
/// Deliberately strict so ordinary text like `3 < 5 > 2` is never matched.
fn is_xml_tag_line(t: &str) -> bool {
    match t.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        Some(inner) => {
            let name = inner.strip_prefix('/').unwrap_or(inner);
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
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

    /// Regression for the "Insufficient Space of 512" batch overflow: a prompt
    /// longer than the 512-token prefill batch must still produce output.
    ///
    /// Loads the real ~3 GB Gemma GGUF, so it's `#[ignore]`d by default — run
    /// explicitly with `cargo test -p llm-local -- --ignored`. Skips (passes)
    /// if the model can't be resolved on this machine.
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
    fn flatten_drops_tools_and_xml_tags_keeps_content() {
        let ctx = "\
<directives>
Identity: You are VESPER.
</directives>

<conversation>
user: Hello dear.
assistant: Hello.
</conversation>

<tools>
- recall_search: { ...huge schema... }
- archive: { ... }
</tools>

<current_turn>
user: Where are you from?
</current_turn>";
        let flat = flatten_context(ctx);
        // Section tags and the whole tools block are gone…
        assert!(!flat.contains('<'), "XML tags/tools leaked: {flat:?}");
        assert!(!flat.contains("recall_search"), "tools block leaked: {flat:?}");
        // …but the persona, history, and the actual question survive.
        assert!(flat.contains("Identity: You are VESPER."));
        assert!(flat.contains("user: Hello dear."));
        assert!(flat.contains("assistant: Hello."));
        assert!(flat.contains("user: Where are you from?"));
        // No runs of blank lines left behind by stripped tags.
        assert!(!flat.contains("\n\n\n"));
    }

    #[test]
    fn flatten_is_noop_for_plain_text_and_keeps_math() {
        // A plain prompt (no XML tags) is unchanged, and `3 < 5 > 2` is NOT a tag.
        let plain = "user: what is 3 < 5 > 2?";
        assert_eq!(flatten_context(plain), plain);
        assert!(!is_xml_tag_line("3 < 5 > 2"));
        assert!(is_xml_tag_line("<directives>"));
        assert!(is_xml_tag_line("</current_turn>"));
    }

    #[test]
    fn parse_messages_folds_preamble_and_splits_turns() {
        let ctx = "\
<directives>
You are VESPER.
</directives>

<conversation>
user: Hello dear.
assistant: Hello.
</conversation>

<tools>
- archive: {...}
</tools>

<current_turn>
user: My name is Sagar.
</current_turn>";
        let msgs = parse_messages(ctx);
        assert_eq!(msgs.len(), 3, "expected user/assistant/user");
        // Directives folded into the FIRST user message.
        assert!(msgs[0].user);
        assert!(msgs[0].text.contains("You are VESPER."));
        assert!(msgs[0].text.contains("Hello dear."));
        // Alternating, current turn last, tools gone.
        assert!(!msgs[1].user && msgs[1].text == "Hello.");
        assert!(msgs[2].user && msgs[2].text == "My name is Sagar.");
        assert!(!msgs.iter().any(|m| m.text.contains("archive")));
    }

    /// Diagnostic (prints, no assert): verifies the model now (a) renders proper
    /// multi-turn via its own template and (b) USES the history — it should
    /// recall the name. Run:
    /// `cargo test -p llm-local --release diag_ -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "loads the real Gemma GGUF; run with --ignored --nocapture"]
    async fn diag_local_llm_remembers_across_turns() {
        use vesper::memory::{
            config::EngramConfig, directive::Mode, memory_node::EngramHandle,
            modality::NeuralImpression,
        };
        let llm = match LocalLlm::new(&LocalLlmConfig::default()) {
            Ok(l) => l,
            Err(e) => { eprintln!("skipping: model unavailable ({e:#})"); return; }
        };

        async fn run(llm: &LocalLlm, p: &str) -> String {
            let mut s = llm.generate(p).await.expect("generate");
            let mut out = String::new();
            while let Some(t) = s.next().await { out.push_str(&t); }
            out
        }

        let mem = EngramHandle::spawn_void(EngramConfig::default());
        mem.ingest(NeuralImpression::UserTranscript("Hello dear.".into())).await;
        mem.ingest(NeuralImpression::AssistantText("Hello. How can I help you today?".into())).await;
        mem.ingest(NeuralImpression::UserTranscript("My name is Sagar.".into())).await;
        mem.ingest(NeuralImpression::AssistantText("Nice to meet you, Sagar.".into())).await;
        let ctx = mem.compose(Mode::Talking, Some("Do you know my name?".into())).await;

        eprintln!("\n===== RENDERED PROMPT =====\n{}\n", llm.format_prompt(&ctx));
        let reply = run(&llm, &ctx).await;
        eprintln!("\n===== REPLY (should recall 'Sagar', no 'assistant:' leak) =====\n{reply}\n");
    }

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

        let mut stream = llm.generate(&long).await.expect("generate");
        let mut got = String::new();
        let mut count = 0usize;
        while let Some(piece) = stream.next().await {
            got.push_str(&piece);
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
