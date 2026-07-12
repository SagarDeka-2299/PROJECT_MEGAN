use std::path::PathBuf;

/// Configuration for [`crate::SupertonicSynth`].
///
/// Use [`SupertonicConfig::new`] to construct with sensible defaults, then
/// tweak fields directly.
#[derive(Debug, Clone)]
pub struct SupertonicConfig {
    /// Directory containing the four ONNX files (`duration_predictor.onnx`,
    /// `text_encoder.onnx`, `vector_estimator.onnx`, `vocoder.onnx`) plus the
    /// `tts.json` and `unicode_indexer.json` configs.
    pub onnx_dir: PathBuf,

    /// One or more voice-style JSON files (e.g. `voice_styles/M1.json`).
    /// Upstream `load_voice_style` accepts a slice so multiple styles can be
    /// averaged; pass a single path for a single voice.
    pub voice_style_paths: Vec<PathBuf>,

    /// Language code: `"en"`, `"ko"`, `"ja"`, … or `"na"` for language-agnostic.
    pub lang: String,

    /// Flow-matching denoise steps. 8 = upstream default. Lower trades quality
    /// for latency.
    pub total_step: usize,

    /// Playback rate scaling. Upstream default 1.05; valid range 0.9..=1.5.
    pub speed: f32,

    /// Silence in seconds inserted between internally-chunked sentences.
    pub chunk_silence_secs: f32,

    /// Target sample rate the synth should emit (Hz). Supertonic is native
    /// 44_100; mismatched values trigger an internal resample via `rubato`.
    /// Set this to whatever `Spec::tts_sample_rate_hz` is.
    pub target_sample_rate_hz: u32,

    /// Bounded mpsc capacity between async callers and the worker thread.
    /// Acts as back-pressure: callers will await once this fills.
    pub request_queue_capacity: usize,

    /// Verbose voice-style loader logging (upstream `load_voice_style` flag).
    pub verbose_voice_load: bool,
}

impl SupertonicConfig {
    /// Construct with sensible defaults: English, 8 denoise steps, speed 1.05,
    /// 0.3 s chunk gap, output at 22_050 Hz, queue capacity 8.
    pub fn new(onnx_dir: PathBuf, voice_style_path: PathBuf) -> Self {
        Self {
            onnx_dir,
            voice_style_paths: vec![voice_style_path],
            lang: "en".into(),
            total_step: 8,
            speed: 1.05,
            chunk_silence_secs: 0.3,
            target_sample_rate_hz: 22_050,
            request_queue_capacity: 8,
            verbose_voice_load: false,
        }
    }
}
