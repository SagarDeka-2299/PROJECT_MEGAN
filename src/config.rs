//! # `config` — Spec
//!
//! **SPEC — System Parameter & Endpointing Configuration.** Captures every
//! tunable parameter of the cascade pipeline so callers have a single, validated
//! configuration surface rather than scattered magic numbers. Must validate
//! before a session can be awakened.

/// Pipeline-wide configuration for a single [`crate::session::NexusSession`].
///
/// All sample rates are in **Hz** (samples per second).
/// All durations are in **milliseconds** unless noted.
///
/// # Example
/// ```rust
/// use vesper::config::Spec;
/// let cfg = Spec::default();
/// ```
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Spec {
    // ── Audio I/O ─────────────────────────────────────────────────────────

    /// Sample rate of raw PCM arriving from the client microphone.
    /// VESPER's ear drums are calibrated to this rate.
    pub input_sample_rate_hz: u32,

    /// Native sample rate of the TTS engine output.
    /// VESPER's vocal cords vibrate at this frequency.
    pub tts_sample_rate_hz: u32,

    /// Target output sample rate for audio sent back to the client.
    /// Resampling is performed in the [`crate::stages::echo`] stage if
    /// `tts_sample_rate_hz != output_sample_rate_hz`.
    pub output_sample_rate_hz: u32,

    // ── Chunk Sizes ────────────────────────────────────────────────────────

    /// Duration (ms) of each fixed-size chunk fed to the VAD model.
    /// Silero VAD typically uses 30 ms.
    pub vad_chunk_duration_ms: u32,

    /// Maximum duration (ms) of a speech segment accumulated before forcing
    /// an ASR flush.  Guards against infinite accumulation on continuous speech.
    pub asr_chunk_duration_ms: u32,

    /// Duration (ms) of each fixed-size chunk sent to the output sink.
    /// Controls jitter buffer granularity.
    pub output_chunk_duration_ms: u32,

    // ── Timing ────────────────────────────────────────────────────────────

    /// Silence duration (ms) after the last speech chunk before the
    /// [`crate::stages::pulse`] flushes the audio accumulator and
    /// signals end-of-utterance.  600 ms is the original Python value.
    pub silence_timeout_ms: u64,

    // ── Sentence Splitting (Clause) ───────────────────────────────────

    /// Minimum number of characters accumulated before [`crate::audio::Clause`]
    /// will emit a sentence on punctuation.  Prevents tiny TTS calls.
    pub str_accumulator_min_len: usize,

    /// Hard cap: if no punctuation is found by this length the filter emits
    /// at the nearest word boundary.  Prevents huge TTS chunks.
    /// Corresponds to improvement §7.3 in ARCHITECTURE.md.
    pub str_accumulator_max_len: usize,

    // ── TTS Coalescer ─────────────────────────────────────────────────────

    /// Hard cap (chars) on one coalesced TTS segment. The
    /// [`crate::stages::chorus`] loop merges short sentences arriving
    /// back-to-back while a previous synthesis is in flight — but never
    /// produces a single `synthesize()` call wider than this. Must be
    /// `>= str_accumulator_max_len` (validated). Defaults to **300**.
    pub tts_max_segment_chars: usize,

    // ── Back-Pressure ─────────────────────────────────────────────────────

    /// Bounded capacity of the [`crate::stages::oracle`] → TTS text channel.
    /// When full, `oracle_loop` naturally back-pressures the LLM read loop.
    pub text_queue_capacity: usize,

    /// Bounded capacity of the [`crate::stages::chorus`] → output audio channel.
    /// When full, `chorus_loop` naturally back-pressures TTS.
    /// Corresponds to improvement §7.6 in ARCHITECTURE.md.
    pub audio_out_queue_capacity: usize,

    // ── Turn Detection (audio + text fast path) ───────────────────────────

    /// ISO-639-1 language code passed to the text turn detector and used to
    /// select its per-language threshold. Defaults to `"en"`.
    pub language: String,

    /// Probability above which the audio turn detector counts as "user ended
    /// their turn". `pipecat-ai/smart-turn-v3` returns calibrated probabilities
    /// in `[0, 1]`; 0.7 is the documented default.
    pub audio_eou_threshold: f32,

    /// Rolling window of speech audio (ms) fed to the audio turn detector each
    /// time it runs. `smart-turn-v3` accepts up to 8 000 ms; 2 000 ms is the
    /// sweet spot between latency and accuracy.
    pub audio_eou_window_ms: u32,

    /// How often (ms) [`crate::stages::pulse`] runs the audio turn
    /// detector while the user has been speaking. Lower = faster fast-path
    /// firing, but more CPU. 200 ms ≫ smart-turn-v3's ~15 ms inference.
    pub audio_eou_run_interval_ms: u32,

    /// Skip the text turn detector if the current transcript is shorter than
    /// this many characters. Avoids spurious calls on partial single-word
    /// transcripts where the language model has nothing to grip on.
    pub text_eou_min_chars: usize,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            input_sample_rate_hz:     16_000,
            tts_sample_rate_hz:       22_050,
            output_sample_rate_hz:    16_000,
            vad_chunk_duration_ms:    30,
            asr_chunk_duration_ms:    30_000,   // 30 s max utterance
            output_chunk_duration_ms: 20,
            silence_timeout_ms:       600,
            str_accumulator_min_len:  20,
            str_accumulator_max_len:  150,
            tts_max_segment_chars:    300,
            text_queue_capacity:      32,
            audio_out_queue_capacity: 64,
            language:                  "en".to_string(),
            audio_eou_threshold:       0.7,
            audio_eou_window_ms:       2_000,
            audio_eou_run_interval_ms: 200,
            text_eou_min_chars:        4,
        }
    }
}

impl Spec {
    /// Returns the number of **bytes** (i16 = 2 bytes per sample) that one
    /// VAD chunk contains.
    #[inline]
    pub fn vad_chunk_bytes(&self) -> usize {
        (self.input_sample_rate_hz as usize
            * self.vad_chunk_duration_ms as usize
            / 1000)
            * 2  // 2 bytes per i16 sample
    }

    /// Returns the number of **f32 samples** that one ASR audio segment may hold.
    #[inline]
    pub fn asr_chunk_samples(&self) -> usize {
        self.input_sample_rate_hz as usize
            * self.asr_chunk_duration_ms as usize
            / 1000
    }

    /// Returns the number of **bytes** (i16) that one output chunk contains.
    #[inline]
    pub fn output_chunk_bytes(&self) -> usize {
        (self.output_sample_rate_hz as usize
            * self.output_chunk_duration_ms as usize
            / 1000)
            * 2
    }

    /// Validate the blueprint.  Returns `Err` if any parameter is obviously wrong.
    pub fn validate(&self) -> crate::error::VesperResult<()> {
        use crate::error::Fault;

        if self.input_sample_rate_hz == 0 {
            return Err(Fault::ConfigInvalid(
                "input_sample_rate_hz must be > 0".into(),
            ));
        }
        if self.str_accumulator_min_len >= self.str_accumulator_max_len {
            return Err(Fault::ConfigInvalid(
                "str_accumulator_min_len must be < str_accumulator_max_len".into(),
            ));
        }
        if self.tts_max_segment_chars < self.str_accumulator_max_len {
            return Err(Fault::ConfigInvalid(
                "tts_max_segment_chars must be >= str_accumulator_max_len \
                 (the coalescer can never produce a segment narrower than the \
                 sentence splitter's own hard cap)".into(),
            ));
        }
        if self.silence_timeout_ms == 0 {
            return Err(Fault::ConfigInvalid(
                "silence_timeout_ms must be > 0".into(),
            ));
        }
        if !(0.0..=1.0).contains(&self.audio_eou_threshold) {
            return Err(Fault::ConfigInvalid(
                "audio_eou_threshold must be in [0.0, 1.0]".into(),
            ));
        }
        if self.audio_eou_window_ms == 0 || self.audio_eou_run_interval_ms == 0 {
            return Err(Fault::ConfigInvalid(
                "audio_eou_window_ms and audio_eou_run_interval_ms must be > 0".into(),
            ));
        }
        Ok(())
    }
}
