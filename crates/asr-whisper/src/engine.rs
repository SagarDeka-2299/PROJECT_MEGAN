//! Whisper engine — implements [`SpeechDecoder`] over `whisper-rs`.

use std::sync::Arc;

use async_trait::async_trait;
use tracing::{debug, info, warn};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use vesper::traits::SpeechDecoder;

use crate::config::WhisperBackendConfig;

/// Whisper ASR backend.
///
/// The `WhisperContext` (model weights) is loaded once and shared across all
/// sessions via `Arc`. A fresh `WhisperState` is created per `transcribe()`
/// call — states are cheap; only the context is expensive.
pub struct WhisperAsr {
    ctx: Arc<WhisperContext>,
    cfg: WhisperBackendConfig,
    sample_rate: u32,
}

/// Build-time-baked models dir (set by `build.rs`; empty if the fetch was skipped).
/// The ~190 MB GGML weights are fetched at build time and loaded from disk here.
const MODELS_DIR: &str = match option_env!("WHISPER_MODELS_DIR") {
    Some(d) => d,
    None => "",
};
const WHISPER_FILE: &str = "whisper-small.bin";

impl WhisperAsr {
    /// Construct from a [`WhisperBackendConfig`].
    ///
    /// Uses the embedded Whisper-small Q5_1 model unless `cfg.model` points
    /// at an existing file (override hook for a larger Whisper variant).
    pub fn new(cfg: &WhisperBackendConfig) -> anyhow::Result<Self> {
        // Resolve the build-provisioned GGML from disk (config path override wins).
        let override_path = if cfg.model.as_os_str().is_empty() {
            None
        } else {
            Some(cfg.model.as_path())
        };
        let model_path = vesper::model_path::resolve(WHISPER_FILE, override_path, MODELS_DIR)?;
        // GPU offload when a backend was compiled in; whisper.cpp silently falls
        // back to CPU if there's no device, and `use_gpu=false` forces CPU.
        let mut ctx_params = WhisperContextParameters::default();
        ctx_params.use_gpu(cfg.use_gpu);
        let ctx = WhisperContext::new_with_params(
            &model_path.to_string_lossy(),
            ctx_params,
        )
        .map_err(|e| anyhow::anyhow!("WhisperContext load {}: {e}", model_path.display()))?;

        info!(
            target: "asr_whisper",
            model = %model_path.display(),
            language = ?cfg.language,
            threads = cfg.num_threads,
            translate = cfg.translate,
            "✅ Whisper context loaded"
        );

        Ok(Self {
            ctx:         Arc::new(ctx),
            cfg:         cfg.clone(),
            sample_rate: 16_000,
        })
    }
}

#[async_trait]
impl SpeechDecoder for WhisperAsr {
    async fn transcribe(&self, chunk: &[f32]) -> anyhow::Result<Option<String>> {
        let min_samples = (self.sample_rate as usize) / 10;
        if chunk.len() < min_samples {
            debug!(target: "asr_whisper", samples = chunk.len(), "chunk too short — skipping");
            return Ok(None);
        }

        let dur_s = chunk.len() as f32 / self.sample_rate as f32;
        if dur_s > 30.0 {
            warn!(
                target: "asr_whisper",
                duration_s = dur_s,
                "utterance >30 s — Whisper handles long-form via its own chunking, but \
                 expect higher latency"
            );
        }

        let ctx = self.ctx.clone();
        let cfg = self.cfg.clone();
        let mut samples = chunk.to_vec();

        // whisper.cpp rejects inputs shorter than 1000 ms ("input is too short")
        // and returns nothing. Short utterances ("yes", "hi", "stop") are common
        // in conversation, so pad with trailing silence to ~1.1 s — whisper then
        // transcribes them normally (it recommends exactly this).
        let min_whisper = self.sample_rate as usize + self.sample_rate as usize / 10;
        if samples.len() < min_whisper {
            samples.resize(min_whisper, 0.0);
        }

        // whisper.cpp inference is synchronous and CPU-bound.
        let text = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
            let mut state = ctx
                .create_state()
                .map_err(|e| anyhow::anyhow!("WhisperContext::create_state failed: {e}"))?;

            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_n_threads(cfg.num_threads);
            params.set_translate(cfg.translate);
            params.set_print_special(false);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_timestamps(false);
            params.set_suppress_blank(true);
            params.set_single_segment(false);
            if let Some(ref lang) = cfg.language {
                params.set_language(Some(lang.as_str()));
            }

            state
                .full(params, &samples)
                .map_err(|e| anyhow::anyhow!("WhisperState::full failed: {e}"))?;

            let n = state
                .full_n_segments()
                .map_err(|e| anyhow::anyhow!("full_n_segments failed: {e}"))?;

            let mut out = String::new();
            for i in 0..n {
                let seg = state
                    .full_get_segment_text(i)
                    .map_err(|e| anyhow::anyhow!("full_get_segment_text({i}) failed: {e}"))?;
                out.push_str(&seg);
            }
            Ok(out)
        })
        .await??;

        let trimmed = text.trim();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            Ok(Some(trimmed.to_string()))
        }
    }
}
