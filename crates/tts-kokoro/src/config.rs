use std::path::PathBuf;

/// Configuration for [`crate::KokoroSynth`].
#[derive(Debug, Clone)]
pub struct KokoroConfig {
    /// Override path to `kokoro-v1.0.onnx` (must exist). Empty = the
    /// build-provisioned file.
    pub model_path: PathBuf,

    /// Override path to `voices-v1.0.bin` (must exist). Empty = build-provisioned.
    pub voices_path: PathBuf,

    /// Voice name from the 54-voice catalog — e.g. `"af_heart"` (grade A,
    /// recommended), `"af_bella"`, `"bf_emma"`, `"jf_alpha"`, …
    pub voice: String,

    /// Single-char language code per upstream phonemizer: `"a"` American
    /// English, `"b"` British, `"j"` Japanese, `"z"` Mandarin, `"e"` Spanish,
    /// `"f"` French, `"h"` Hindi, `"i"` Italian, `"p"` Brazilian Portuguese.
    pub lang: String,

    /// Playback rate (default 1.0).
    pub speed: f32,

    /// Frames of leading silence to pad before audio. `None` = no pad.
    pub initial_silence: Option<usize>,

    /// Bounded queue between async callers and the worker thread (back-pressure).
    pub request_queue_capacity: usize,
}

impl Default for KokoroConfig {
    /// Build-provisioned model, voice `af_heart`, American English, speed 1.0.
    fn default() -> Self {
        Self {
            model_path: PathBuf::new(),
            voices_path: PathBuf::new(),
            voice: "af_heart".into(),
            lang: "a".into(),
            speed: 1.0,
            initial_silence: None,
            request_queue_capacity: 8,
        }
    }
}
