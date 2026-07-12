//! SenseVoice engine — implements [`SpeechDecoder`] over `sherpa-rs`.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use sherpa_rs::sense_voice::{SenseVoiceConfig, SenseVoiceRecognizer};
use tracing::{debug, info, warn};

use vesper::traits::SpeechDecoder;

use crate::config::SenseVoiceBackendConfig;

/// SenseVoice int8 ONNX baked in at build time (~234 MB).
static SENSEVOICE_ONNX: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/model.int8.onnx"));
/// Tokens vocabulary (~150 KB).
static SENSEVOICE_TOKENS: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/tokens.txt"));

fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("vesper")
        .join("embedded")
        .join("sensevoice")
}

/// Extract embedded weights to disk once. sherpa-rs opens files via `fopen`
/// so byte slices are not an option.
fn extract_models() -> anyhow::Result<(PathBuf, PathBuf)> {
    let dir = cache_dir();
    fs::create_dir_all(&dir)?;
    let model_path = dir.join("model.int8.onnx");
    let tokens_path = dir.join("tokens.txt");

    if !file_matches(&model_path, SENSEVOICE_ONNX.len()) {
        let staging = model_path.with_extension("partial");
        fs::File::create(&staging)?.write_all(SENSEVOICE_ONNX)?;
        fs::rename(&staging, &model_path)?;
    }
    if !file_matches(&tokens_path, SENSEVOICE_TOKENS.len()) {
        let staging = tokens_path.with_extension("partial");
        fs::File::create(&staging)?.write_all(SENSEVOICE_TOKENS)?;
        fs::rename(&staging, &tokens_path)?;
    }
    Ok((model_path, tokens_path))
}

fn file_matches(path: &std::path::Path, expected_len: usize) -> bool {
    fs::metadata(path).map(|m| m.len() as usize == expected_len).unwrap_or(false)
}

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
        // Use user-supplied paths if both exist; otherwise extract the
        // embedded blobs to the cache dir and use those.
        let (model_path, tokens_path) = if cfg.model.exists() && cfg.tokens.exists() {
            (cfg.model.clone(), cfg.tokens.clone())
        } else {
            extract_models()?
        };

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
            let mut guard = recognizer.lock().expect("SenseVoice recognizer mutex poisoned");
            let result = guard.transcribe(sr, &samples);
            result.text
        })
        .await?;

        // Strip SenseVoice's special tags (`<|HAPPY|>`, `<|en|>`, etc.).
        // Phase-2 follow-up: parse + emit into Engram as
        // NeuralImpression::EmotionalContext / AmbientSound instead of dropping.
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
    let mut prev = '\0';
    for c in s.chars() {
        if !in_tag && c == '<' {
            in_tag = true;
            prev = c;
            continue;
        }
        if in_tag {
            if c == '>' {
                in_tag = false;
            }
            prev = c;
            continue;
        }
        out.push(c);
        prev = c;
    }
    let _ = prev;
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
