//! SenseVoice engine — implements [`SpeechDecoder`] over `sherpa-rs`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use sherpa_rs::sense_voice::{SenseVoiceConfig, SenseVoiceRecognizer};
use tracing::{debug, info, warn};

use vesper::traits::SpeechDecoder;

use crate::config::SenseVoiceBackendConfig;

/// SenseVoice ASR backend.
///
/// The underlying `SenseVoiceRecognizer` requires `&mut self` to transcribe
/// (see sherpa-rs FFI safety model), so we wrap it in a `Mutex` to allow sharing
/// across multiple `NexusSession`s. Contention is bounded — each call is
/// CPU-bound but fast (~25 ms for a 3 s utterance), and sessions normally
/// produce one utterance at a time. Heavy concurrent workloads should
/// construct one `SenseVoiceAsr` per session instead.
pub struct SenseVoiceAsr {
    recognizer: Arc<Mutex<SenseVoiceRecognizer>>,
    sample_rate: u32,
}

impl SenseVoiceAsr {
    /// Construct from a [`SenseVoiceBackendConfig`].
    ///
    /// Fails fast if the model or tokens file is missing or invalid.
    pub fn new(cfg: &SenseVoiceBackendConfig) -> anyhow::Result<Self> {
        // Build-provisioned files (fetched at build time); overrides must exist.
        let model_path = vesper::resolve_model!("sensevoice/model.int8.onnx", Some(&cfg.model))?;
        let tokens_path = vesper::resolve_model!("sensevoice/tokens.txt", Some(&cfg.tokens))?;

        let sherpa_cfg = SenseVoiceConfig {
            model:       model_path.to_string_lossy().into_owned(),
            tokens:      tokens_path.to_string_lossy().into_owned(),
            language:    cfg.language.clone(),
            use_itn:     cfg.use_itn,
            num_threads: Some(cfg.num_threads),
            provider:    Some("cpu".to_string()),
            debug:       false,
        };

        let recognizer = SenseVoiceRecognizer::new(sherpa_cfg)
            .map_err(|e| anyhow::anyhow!("sherpa-rs SenseVoiceRecognizer::new failed: {e}"))?;

        info!(
            target: "asr_sensevoice",
            model = %model_path.display(),
            language = %cfg.language,
            threads = cfg.num_threads,
            use_itn = cfg.use_itn,
            "✅ SenseVoice recognizer ready"
        );

        Ok(Self {
            recognizer:  Arc::new(Mutex::new(recognizer)),
            sample_rate: 16_000,
        })
    }
}

#[async_trait]
impl SpeechDecoder for SenseVoiceAsr {
    async fn transcribe(&self, chunk: &[f32]) -> anyhow::Result<Option<String>> {
        // SenseVoice expects ≥100 ms of audio — anything shorter is almost
        // certainly silence/noise that VAD let through.
        let min_samples = (self.sample_rate as usize) / 10;
        if chunk.len() < min_samples {
            debug!(target: "asr_sensevoice", samples = chunk.len(), "chunk too short — skipping");
            return Ok(None);
        }

        // Warn (but don't truncate) on >30 s utterances. SenseVoice's offline
        // mode is best at ≤30 s; longer chunks just run slower.
        let dur_s = chunk.len() as f32 / self.sample_rate as f32;
        if dur_s > 30.0 {
            warn!(
                target: "asr_sensevoice",
                duration_s = dur_s,
                "utterance >30 s — consider VAD chunking upstream"
            );
        }

        let recognizer = self.recognizer.clone();
        let samples    = chunk.to_vec();
        let sr         = self.sample_rate;

        // sherpa-onnx inference is synchronous CPU-bound — must go on the
        // blocking pool so we don't starve Frame/Pulse/Chorus.
        let raw_text = tokio::task::spawn_blocking(move || {
            let mut guard = recognizer.lock().unwrap_or_else(|p| p.into_inner());
            let result = guard.transcribe(sr, &samples);
            result.text
        })
        .await?;

        // Strip SenseVoice's special tags (`<|HAPPY|>`, `<|en|>`, etc.).
        let cleaned = strip_special_tags(&raw_text);

        if cleaned.trim().is_empty() {
            Ok(None)
        } else {
            Ok(Some(cleaned))
        }
    }
}

/// Strip the `<|TAG|>` special tokens SenseVoice interleaves into its output.
/// Keeps everything outside the tag brackets.
fn strip_special_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' if !in_tag => in_tag = true,
            // A tag separates segments: keep the words on either side apart.
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::strip_special_tags;

    #[test]
    fn strips_language_emotion_event_tags() {
        let raw = "<|en|><|NEUTRAL|><|Speech|><|withitn|> Hello Vesper, what time is it?";
        assert_eq!(strip_special_tags(raw), "Hello Vesper, what time is it?");
    }

    #[test]
    fn empty_after_strip_returns_empty() {
        let raw = "<|en|><|NEUTRAL|><|Speech|>";
        assert_eq!(strip_special_tags(raw), "");
    }

    #[test]
    fn preserves_inner_text_only() {
        let raw = "<|zh|>你好<|HAPPY|>世界";
        assert_eq!(strip_special_tags(raw), "你好 世界");
    }
}
