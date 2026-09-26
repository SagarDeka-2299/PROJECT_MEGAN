//! Pipeline-lane state for the Call screen.
//!
//! `LaneState` holds the latest value of every per-stage progress event
//! ([`vesper::SessionEvent`] variants like `VadFrame`,
//! `AudioEou`, `TextEou`, `GateFired`, etc.). The TUI's `draw_call`
//! renders one row per lane with an emoji + bar + value, in color, so
//! the user can SEE exactly which pipeline stage is currently the
//! bottleneck (or where audio is being silently dropped).
//!
//! All updates are O(1) (single-field writes). The struct is `Clone` +
//! small so the TUI can snapshot it cheaply per draw call.

use std::time::Instant;

use vesper::{GatePath, SessionEvent};

/// One lane's recency stamp — used to fade rows that haven't updated
/// recently (e.g. "ASR was busy 4 seconds ago" displays dim).
#[derive(Debug, Clone, Copy)]
pub struct Fresh(pub Instant);

impl Default for Fresh {
    fn default() -> Self {
        // Far enough in the past that everything renders "stale" until
        // it gets its first event.
        Fresh(Instant::now() - std::time::Duration::from_secs(3600))
    }
}

impl Fresh {
    /// Is this lane's last update within `window` ms?
    pub fn within(&self, window_ms: u64) -> bool {
        self.0.elapsed().as_millis() as u64 <= window_ms
    }
}

#[derive(Debug, Clone, Default)]
pub struct LaneState {
    // 🎤 Mic / 🔊 speaker levels come from the audio devices, not events
    // (see `App::meters`).

    // 🗣️ VAD
    pub vad_is_speech: bool,
    pub vad_rms: f32,
    pub vad_fresh: Fresh,

    // ⏱️ Silence countdown
    pub silence_remaining_ms: Option<u64>,
    pub silence_fresh: Fresh,

    // 🎧 Audio EOU
    pub audio_eou_armed: bool,
    pub audio_eou_prob: f32,
    pub audio_eou_threshold: f32,
    pub audio_eou_fresh: Fresh,

    // 🔤 Text EOU
    pub text_eou_armed: bool,
    pub text_eou_prob: f32,
    pub text_eou_threshold: f32,
    pub text_eou_fresh: Fresh,

    // 🎙️ ASR
    pub asr_busy: bool,
    pub asr_last_transcript: String,
    pub asr_fresh: Fresh,

    // 🚪 Gate
    pub gate_last_path: Option<GatePath>,
    pub gate_fresh: Fresh,

    // 💭 LLM
    pub llm_streaming: bool,
    pub llm_token_count: usize,
    pub llm_fresh: Fresh,

    // 🔉 TTS
    pub tts_active: bool,
    pub tts_sentence_idx: usize,
    pub tts_chars: usize,
    pub tts_last_samples: usize,
    pub tts_fresh: Fresh,

    // 🔊 Playback (post-echo forwarding)
    pub playback_total_bytes: u64,
    pub playback_last_chunk_bytes: usize,
    pub playback_fresh: Fresh,

    // ⚠️ Last Warn / Error surfaced
    pub last_warn: Option<String>,
    pub last_warn_fresh: Fresh,
    pub last_error: Option<String>,
    pub last_error_fresh: Fresh,
}

impl LaneState {
    /// Apply one SessionEvent to the lane state. Returns `true` if the
    /// event was a lane update (so the caller knows to redraw); the
    /// state-machine / transcript events are handled separately by the
    /// caller and return `false`.
    pub fn apply(&mut self, ev: &SessionEvent) -> bool {
        let now = Fresh(Instant::now());
        match ev {
            SessionEvent::VadFrame { is_speech, rms } => {
                self.vad_is_speech = *is_speech;
                self.vad_rms = *rms;
                self.vad_fresh = now;
                true
            }
            SessionEvent::SilenceCountdown { remaining_ms } => {
                self.silence_remaining_ms = Some(*remaining_ms);
                self.silence_fresh = now;
                true
            }
            SessionEvent::AudioEou { prob, threshold } => {
                self.audio_eou_armed = true;
                self.audio_eou_prob = *prob;
                self.audio_eou_threshold = *threshold;
                self.audio_eou_fresh = now;
                true
            }
            SessionEvent::AudioEouArmed { threshold } => {
                self.audio_eou_armed = true;
                self.audio_eou_threshold = *threshold;
                true
            }
            SessionEvent::TextEou { prob, threshold } => {
                self.text_eou_armed = true;
                self.text_eou_prob = *prob;
                self.text_eou_threshold = *threshold;
                self.text_eou_fresh = now;
                true
            }
            SessionEvent::TextEouArmed { threshold } => {
                self.text_eou_armed = true;
                self.text_eou_threshold = *threshold;
                true
            }
            SessionEvent::AsrBusy(b) => {
                self.asr_busy = *b;
                self.asr_fresh = now;
                true
            }
            SessionEvent::UserTranscript(t) => {
                // Also useful for the ASR lane preview, not just the
                // transcript view.
                self.asr_last_transcript = t.clone();
                self.asr_fresh = now;
                false  // primary handler is the transcript record
            }
            SessionEvent::GateFired { path } => {
                self.gate_last_path = Some(*path);
                self.gate_fresh = now;
                true
            }
            SessionEvent::LlmStreaming(b) => {
                self.llm_streaming = *b;
                self.llm_fresh = now;
                true
            }
            SessionEvent::LlmTokenCount(n) => {
                self.llm_token_count = *n;
                self.llm_fresh = now;
                true
            }
            SessionEvent::TtsActive { sentence_idx, chars } => {
                self.tts_active = true;
                self.tts_sentence_idx = *sentence_idx;
                self.tts_chars = *chars;
                self.tts_fresh = now;
                true
            }
            SessionEvent::TtsSynthesized { sentence_idx, samples } => {
                self.tts_active = false;
                self.tts_sentence_idx = *sentence_idx;
                self.tts_last_samples = *samples;
                self.tts_fresh = now;
                true
            }
            SessionEvent::PlaybackQueued { bytes, total_so_far } => {
                self.playback_last_chunk_bytes = *bytes;
                self.playback_total_bytes = *total_so_far;
                self.playback_fresh = now;
                true
            }
            SessionEvent::Warn(msg) => {
                self.last_warn = Some(msg.clone());
                self.last_warn_fresh = now;
                true
            }
            SessionEvent::Error(msg) | SessionEvent::Fatal(msg) => {
                self.last_error = Some(msg.clone());
                self.last_error_fresh = now;
                true
            }
            SessionEvent::ProviderFailover { slot, from, to, reason } => {
                self.last_warn = Some(format!("{slot}: provider #{from} → #{to} ({reason})"));
                self.last_warn_fresh = now;
                true
            }
            SessionEvent::StageRestarted { stage } => {
                self.last_warn = Some(format!("stage `{stage}` restarted"));
                self.last_warn_fresh = now;
                true
            }
            SessionEvent::BargeIn
            | SessionEvent::State(_)
            | SessionEvent::AssistantToken(_)
            | SessionEvent::AssistantSentence(_) => false,
        }
    }
}
