use std::path::PathBuf;

/// Configuration for [`crate::KokoroSynth`].
///
/// Use [`KokoroConfig::new`] to construct with sensible defaults, then tweak
/// fields directly.
#[derive(Debug, Clone)]
pub struct KokoroConfig {
    /// Path to `kokoro-v1.0.onnx` (the single fp32 ONNX file).
    ///
    /// If the file doesn't exist, upstream `TTSKoko::new` will auto-download
    /// from the kokoro-onnx GitHub release on first construction. For
    /// air-gapped deployments, pre-fetch the file and pass an existing path.
    pub model_path: PathBuf,

    /// Path to `voices-v1.0.bin` (NPZ archive of all 54 voice tensors).
    ///
    /// Same auto-download behavior as `model_path`.
    pub voices_path: PathBuf,

    /// Voice name from the 54-voice catalog — e.g. `"af_heart"` (grade A,
    /// recommended), `"af_bella"` (grade A-), `"bf_emma"`, `"jf_alpha"`, etc.
    /// See `VOICES.md` in the Hugging Face model card for the full list.
    pub voice: String,

    /// Single-char language code per upstream phonemizer:
    /// `"a"` American English, `"b"` British, `"j"` Japanese, `"z"` Mandarin,
    /// `"e"` Spanish, `"f"` French, `"h"` Hindi, `"i"` Italian, `"p"`
    /// Brazilian Portuguese. Default `"a"`.
    pub lang: String,

    /// Playback rate. Default 1.0; upstream accepts any positive float.
    pub speed: f32,

    /// Frames of leading silence to pad before audio. `None` = no pad.
    pub initial_silence: Option<usize>,

    /// Target sample rate the synth should emit (Hz). Kokoro is native
    /// 24_000; mismatched values trigger an internal resample via `rubato`.
    /// Set this to match `Spec::tts_sample_rate_hz`.
    pub target_sample_rate_hz: u32,

    /// Bounded mpsc capacity between async callers and the worker thread.
    /// Acts as back-pressure: callers will await once this fills.
    pub request_queue_capacity: usize,
}

impl KokoroConfig {
    /// Sensible defaults: voice `af_heart` (the only A-grade voice in the
    /// catalog), language `"a"` (American English), speed 1.0, no leading
    /// silence, output at 22_050 Hz, queue capacity 8.
    pub fn new(model_path: PathBuf, voices_path: PathBuf) -> Self {
        Self {
            model_path,
            voices_path,
            voice: "af_heart".into(),
            lang: "a".into(),
            speed: 1.0,
            initial_silence: None,
            target_sample_rate_hz: 22_050,
            request_queue_capacity: 8,
        }
    }
}
