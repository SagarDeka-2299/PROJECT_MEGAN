//! Engine — ONNX inference over the livekit/turn-detector Qwen2.5-0.5B distill.
//!
//! Forward pass:
//!   1. Build the Qwen chat prompt from the recent transcript turns (see
//!      [`crate::preprocess`]).
//!   2. Tokenise to `input_ids` via the HF `tokenizers` crate.
//!   3. Truncate to 128 tokens *from the head* — recent context wins.
//!   4. Run ONNX. Inputs: `input_ids` (always), `attention_mask` (if the model
//!      declares it). Output: logits `[1, seq_len, vocab_size]`.
//!   5. Take the last position's logits, softmax, return `P(<|im_end|>)`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ndarray::Array2;
use ort::session::{Session, SessionInputValue};
use ort::value::Value;
use tokenizers::Tokenizer;
use tracing::{debug, info, warn};

use vesper::traits::TextTurnDetector;

use crate::config::LiveKitTurnConfig;
use crate::languages::{load_thresholds, DEFAULT_THRESHOLD};
use crate::preprocess::render_chat;

/// Register the platform GPU execution provider (CoreML on macOS, CUDA
/// elsewhere) ahead of CPU. ONNX Runtime falls back to CPU automatically if the
/// provider can't initialise, so machines with no accelerator still work.
fn with_accel(
    builder: ort::session::builder::SessionBuilder,
) -> ort::Result<ort::session::builder::SessionBuilder> {
    #[cfg(target_os = "macos")]
    {
        builder.with_execution_providers([ort::execution_providers::CoreML::default().build()])
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder.with_execution_providers([ort::execution_providers::CUDA::default().build()])
    }
}

/// Build-time-baked models dir (set by `build.rs`; empty if the fetch was
/// skipped). The model + tokenizer + languages files are fetched at build time
/// and loaded from disk at runtime.
const MODELS_DIR: &str = match option_env!("LIVEKIT_MODELS_DIR") {
    Some(d) => d,
    None => "",
};

/// Maximum number of input_ids the model attends to (per the model card).
const MAX_TOKENS: usize = 128;
/// Qwen2.5 tokenizer token literal for end-of-turn.
const IM_END_TOKEN: &str = "<|im_end|>";

pub struct LiveKitTurn {
    session: Arc<Mutex<Session>>,
    tokenizer: Arc<Tokenizer>,
    /// `<|im_end|>` token id resolved from the tokenizer at construction.
    im_end_id: u32,
    /// Names of inputs the ONNX model actually declares (for selective feeding
    /// of `attention_mask`).
    input_names: HashSet<String>,
    /// Per-language firing thresholds.
    thresholds: HashMap<String, f32>,
}

impl LiveKitTurn {
    pub fn new(cfg: &LiveKitTurnConfig) -> anyhow::Result<Self> {
        // Resolve the three build-provisioned files from disk (config overrides win).
        let tok_path = if !cfg.tokenizer.as_os_str().is_empty() && cfg.tokenizer.exists() {
            cfg.tokenizer.clone()
        } else {
            vesper::model_path::resolve("tokenizer.json", None, MODELS_DIR)?
        };
        let model_path = if !cfg.model.as_os_str().is_empty() && cfg.model.exists() {
            cfg.model.clone()
        } else {
            vesper::model_path::resolve("model_q8.onnx", None, MODELS_DIR)?
        };
        let lang_path = if !cfg.languages_json.as_os_str().is_empty() && cfg.languages_json.exists() {
            cfg.languages_json.clone()
        } else {
            vesper::model_path::resolve("languages.json", None, MODELS_DIR)?
        };

        let tokenizer = Tokenizer::from_file(&tok_path)
            .map_err(|e| anyhow::anyhow!("loading tokenizer.json: {e}"))?;
        let im_end_id = tokenizer
            .token_to_id(IM_END_TOKEN)
            .ok_or_else(|| anyhow::anyhow!("tokenizer does not contain `{IM_END_TOKEN}`"))?;

        let session = with_accel(Session::builder()?)?
            .with_intra_threads(cfg.num_threads.max(1) as usize)?
            .commit_from_file(&model_path)?;

        let input_names: HashSet<String> =
            session.inputs().iter().map(|i| i.name().to_string()).collect();

        let thresholds = load_thresholds(&lang_path)?;

        info!(
            target: "turn_detector_livekit",
            model = %model_path.display(),
            tokenizer = %tok_path.display(),
            n_languages = thresholds.len(),
            im_end_id,
            "✅ livekit text turn detector ready"
        );

        Ok(Self {
            session: Arc::new(Mutex::new(session)),
            tokenizer: Arc::new(tokenizer),
            im_end_id,
            input_names,
            thresholds,
        })
    }

    fn encode(&self, transcript_turns: &[String]) -> anyhow::Result<Vec<u32>> {
        let prompt = render_chat(transcript_turns);
        debug!(target: "turn_detector_livekit", prompt_len = prompt.len(), "📝 chat prompt rendered");

        let encoding = self
            .tokenizer
            .encode(prompt, false)
            .map_err(|e| anyhow::anyhow!("tokenizer.encode failed: {e}"))?;
        let mut ids: Vec<u32> = encoding.get_ids().to_vec();
        if ids.len() > MAX_TOKENS {
            let drop = ids.len() - MAX_TOKENS;
            ids.drain(0..drop); // keep the most recent MAX_TOKENS
        }
        Ok(ids)
    }
}

#[async_trait]
impl TextTurnDetector for LiveKitTurn {
    async fn predict(
        &self,
        transcript_turns: &[String],
        _language: &str,
    ) -> anyhow::Result<f32> {
        if transcript_turns.is_empty() {
            return Ok(0.0);
        }
        let ids = self.encode(transcript_turns)?;
        if ids.is_empty() {
            return Ok(0.0);
        }

        let session = self.session.clone();
        let input_names = self.input_names.clone();
        let im_end_id = self.im_end_id;

        let prob = tokenizers_blocking_run(session, input_names, ids, im_end_id).await?;
        debug!(target: "turn_detector_livekit", prob, "🔤 text EOU");
        Ok(prob)
    }

    fn threshold(&self, language: &str) -> f32 {
        self.thresholds
            .get(&language.to_lowercase())
            .copied()
            .unwrap_or_else(|| {
                warn!(
                    target: "turn_detector_livekit",
                    language,
                    default = DEFAULT_THRESHOLD,
                    "no per-language threshold; using default"
                );
                DEFAULT_THRESHOLD
            })
    }
}

/// CPU-bound ONNX call; lives on the blocking pool so we don't starve Tokio
/// workers.
async fn tokenizers_blocking_run(
    session: Arc<Mutex<Session>>,
    input_names: HashSet<String>,
    ids: Vec<u32>,
    im_end_id: u32,
) -> anyhow::Result<f32> {
    tokio::task::spawn_blocking(move || -> anyhow::Result<f32> {
        let seq_len = ids.len();
        let ids_i64: Vec<i64> = ids.iter().map(|&x| x as i64).collect();
        let mask_i64: Vec<i64> = vec![1; seq_len];

        let ids_arr = Array2::from_shape_vec((1, seq_len), ids_i64)?;
        let mask_arr = Array2::from_shape_vec((1, seq_len), mask_i64)?;

        let ids_value = Value::from_array(ids_arr)?;
        let mask_value = Value::from_array(mask_arr)?;

        let mut inputs: Vec<(&str, SessionInputValue)> = Vec::with_capacity(2);
        inputs.push(("input_ids", ids_value.view().into()));
        if input_names.contains("attention_mask") {
            inputs.push(("attention_mask", mask_value.view().into()));
        }

        let mut guard = session
            .lock()
            .map_err(|_| anyhow::anyhow!("livekit session mutex poisoned"))?;
        let outputs = guard.run(inputs)?;

        // The model has several outputs — the logits we want are typically
        // named "logits" and have shape `[1, seq_len, vocab]`. Older code
        // used `outputs.keys().next()` which alphabetically picks a
        // `past_key_values.*` cache tensor first, producing a [1, 17]
        // (or similar) 2-D tensor that obviously isn't 3-D logits.
        //
        // Strategy: prefer a key literally named "logits"; failing that,
        // scan for the first output whose tensor is exactly 3-D.
        let keys: Vec<String> = outputs.keys().map(|k| k.to_string()).collect();

        // Fast path: some exports of this model already emit a ready end-of-turn
        // probability under `prob` (a scalar / 1-element tensor) rather than raw
        // vocab logits. Use it directly — no softmax needed.
        if let Some(prob_key) = keys.iter().find(|k| k.as_str() == "prob") {
            if let Ok((shape, data)) = outputs[prob_key.as_str()].try_extract_tensor::<f32>() {
                let n: usize = shape.iter().map(|d| *d as usize).product();
                if n >= 1 && !data.is_empty() {
                    // Last element = P(end-of-turn) for the final position.
                    return Ok(data[data.len() - 1].clamp(0.0, 1.0));
                }
            }
        }

        let mut key: Option<String> = keys.iter().find(|k| k.as_str() == "logits").cloned();
        if key.is_none() {
            for candidate in &keys {
                if let Ok((s, _)) = outputs[candidate.as_str()].try_extract_tensor::<f32>() {
                    if s.len() == 3 {
                        key = Some(candidate.clone());
                        break;
                    }
                }
            }
        }
        let key = key.ok_or_else(|| {
            anyhow::anyhow!(
                "livekit produced no logits-shaped output (saw keys: {:?})",
                keys
            )
        })?;
        let (shape, data) = outputs[key.as_str()].try_extract_tensor::<f32>()?;
        if shape.len() != 3 {
            anyhow::bail!(
                "livekit output `{}` shape {:?} is not 3-D (expected [batch, seq, vocab])",
                key,
                shape
            );
        }
        let seq = shape[1] as usize;
        let vocab = shape[2] as usize;
        if seq == 0 || vocab == 0 {
            anyhow::bail!("livekit output shape has a zero dim: {:?}", shape);
        }
        let last_pos_start = (seq - 1) * vocab;
        let last_logits = &data[last_pos_start..last_pos_start + vocab];

        let im_end_idx = im_end_id as usize;
        if im_end_idx >= vocab {
            anyhow::bail!(
                "<|im_end|> id {im_end_id} exceeds model vocab size {vocab} — \
                 tokenizer/model mismatch"
            );
        }

        // Softmax over the last-position logits, return P(<|im_end|>).
        // Compute in a numerically stable way.
        let mut max = f32::NEG_INFINITY;
        for &x in last_logits {
            if x > max { max = x; }
        }
        let mut sum = 0.0f64;
        let mut target_exp = 0.0f64;
        for (i, &x) in last_logits.iter().enumerate() {
            let e = ((x - max) as f64).exp();
            sum += e;
            if i == im_end_idx { target_exp = e; }
        }
        let prob = if sum > 0.0 { (target_exp / sum) as f32 } else { 0.0 };
        Ok(prob.clamp(0.0, 1.0))
    })
    .await?
}

#[allow(dead_code)]
fn _ensure_path_used(_p: &Path) {}
