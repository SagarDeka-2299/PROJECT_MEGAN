//! # `config` — Spec
//!
//! **SPEC — System Parameter & Endpointing Configuration.** Every tunable of
//! the cascade in one validated place. A session refuses to awaken on an
//! invalid Spec, so no stage ever has to defend against nonsense values.

use std::time::Duration;

use crate::error::{Fault, VesperResult};

/// Pipeline-wide configuration for one [`crate::session::NexusSession`].
///
/// Sample rates are in Hz, durations in milliseconds.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Spec {
    // ── Audio I/O ─────────────────────────────────────────────────────────
    /// Rate of the i16 mono PCM pushed into `SessionIo::input_tx`.
    pub input_sample_rate_hz: u32,
    /// Rate of the i16 mono PCM delivered on `SessionIo::output_rx`
    /// (TTS audio is resampled to it).
    pub output_sample_rate_hz: u32,
    /// Size of each fixed chunk fed to the VAD.
    pub vad_chunk_duration_ms: u32,
    /// Longest speech segment before a forced ASR flush.
    pub asr_chunk_duration_ms: u32,
    /// Size of each PCM chunk handed to the output sink. Small chunks keep the
    /// consumer's buffer shallow so a barge-in silences the agent quickly.
    pub output_chunk_duration_ms: u32,
    /// Extra delay between handing audio to the sink and it being audible
    /// (device buffer). Calibrates the heard-prefix estimate on barge-in.
    pub output_latency_ms: u32,
    /// How far ahead of real time audio is handed to the sink. Bounds what is
    /// still in flight when the user barges in.
    pub output_lead_ms: u32,

    // ── Endpointing ───────────────────────────────────────────────────────
    /// Silence after the last speech frame that ends an utterance (slow path).
    pub silence_timeout_ms: u64,
    /// A pause this long sends the speech so far to ASR (and the turn judge)
    /// without ending the turn; more speech merges into the same query.
    pub pause_flush_ms: u64,
    /// Audio kept from before speech starts and sent to STT with it (the
    /// VAD's own reporting delay is added on top), so first syllables survive.
    pub speech_pad_before_ms: u64,
    /// A segment goes to STT with at least this much audio after the speech.
    pub speech_pad_after_ms: u64,
    /// Don't ask the turn judge about utterances shorter than this (chars).
    pub judge_min_chars: usize,
    /// After the judge rules a turn unfinished, this much quiet plays the
    /// nudge it picked ("Are you there?"); the turn stays open.
    pub nudge_after_ms: u64,
    /// The backchannel ("Mm-hmm") for an unfinished turn waits this much
    /// further quiet after the ruling; speech in the meantime cancels it.
    pub filler_after_ms: u64,

    // ── Sentence splitting + TTS coalescing ───────────────────────────────
    /// Minimum sentence length (bytes) before punctuation may split.
    pub str_accumulator_min_len: usize,
    /// Hard split length (bytes) when no punctuation arrives.
    pub str_accumulator_max_len: usize,
    /// Widest coalesced TTS request (bytes); `>= str_accumulator_max_len`.
    pub tts_max_segment_chars: usize,

    // ── Back-pressure ─────────────────────────────────────────────────────
    /// Sentences buffered between the LLM and TTS for one turn.
    pub text_queue_capacity: usize,
    /// Synthesized sentences buffered between TTS and playback.
    pub audio_out_queue_capacity: usize,
    /// Output PCM chunks buffered towards the consumer.
    pub output_queue_capacity: usize,
    /// Observability events buffered towards the consumer. High-rate telemetry
    /// is shed first when the consumer falls behind; lifecycle events are kept.
    pub event_queue_capacity: usize,

    // ── Resilience (per-call deadlines, retries, failover) ────────────────
    /// Deadline for one VAD call.
    pub vad_timeout_ms: u64,
    /// Deadline for one ASR call.
    pub stt_timeout_ms: u64,
    /// Deadline from request to first LLM token.
    pub llm_first_token_timeout_ms: u64,
    /// Longest silence between two LLM tokens before the stream is failed.
    pub llm_stall_timeout_ms: u64,
    /// Deadline for one TTS call.
    pub tts_timeout_ms: u64,
    /// Deadline for one turn-judge call.
    pub judge_timeout_ms: u64,
    /// Embedding call deadline (semantic cache); a slow lookup is a miss.
    pub embed_timeout_ms: u64,
    /// Cosine similarity at which a cached answer becomes a candidate for
    /// system 1 (as-is or as context).
    pub semantic_cache_threshold: f32,
    /// Extra attempts for a transient failure (per provider).
    pub retry_attempts: u32,
    /// Pause between retry attempts.
    pub retry_backoff_ms: u64,
    /// How long a failed provider is skipped before it is tried again.
    pub provider_cooldown_ms: u64,

    // ── Barge-in ──────────────────────────────────────────────────────────
    /// Sound over the agent only *pauses* it until the sound is transcribed:
    /// words → the barge-in stands; nothing (a cough, a door, music) → the
    /// reply resumes where it stopped. `false`: any sound cancels at once.
    pub resume_after_noise: bool,
    /// Longest a pause may wait for that verdict before it counts as a real
    /// barge-in.
    pub barge_in_hold_ms: u64,
    /// A resumed reply starts this far before the cut, so the listener
    /// catches the thread again (0: exactly at the cut).
    pub resume_rewind_ms: u64,

    // ── Supervision ───────────────────────────────────────────────────────
    /// Longest a cancelled turn may take to tear down after a barge-in.
    pub bargein_teardown_timeout_ms: u64,
    /// Longest a stage may stay busy on one item before the watchdog restarts it.
    pub stage_stall_timeout_ms: u64,
    /// Watchdog scan interval.
    pub watchdog_interval_ms: u64,
    /// Restarts allowed per stage within `stage_restart_window_ms`.
    pub max_stage_restarts: u32,
    pub stage_restart_window_ms: u64,
    /// Consecutive failed turns (after all retries/fallbacks) before the
    /// session gives up with `SessionEvent::Fatal`.
    pub max_consecutive_failures: u32,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            input_sample_rate_hz: 16_000,
            output_sample_rate_hz: 16_000,
            vad_chunk_duration_ms: 30,
            asr_chunk_duration_ms: 30_000,
            output_chunk_duration_ms: 20,
            output_latency_ms: 0,
            output_lead_ms: 200,

            silence_timeout_ms: 800,
            pause_flush_ms: 250,
            speech_pad_before_ms: 300,
            speech_pad_after_ms: 300,
            judge_min_chars: 4,
            nudge_after_ms: 4_000,
            filler_after_ms: 1_200,

            str_accumulator_min_len: 20,
            str_accumulator_max_len: 150,
            tts_max_segment_chars: 300,

            text_queue_capacity: 32,
            audio_out_queue_capacity: 16,
            output_queue_capacity: 64,
            event_queue_capacity: 4_096,

            vad_timeout_ms: 250,
            stt_timeout_ms: 10_000,
            llm_first_token_timeout_ms: 10_000,
            llm_stall_timeout_ms: 5_000,
            tts_timeout_ms: 10_000,
            judge_timeout_ms: 1_500,
            embed_timeout_ms: 1_000,
            semantic_cache_threshold: 0.5,
            retry_attempts: 1,
            retry_backoff_ms: 150,
            provider_cooldown_ms: 30_000,

            resume_after_noise: true,
            barge_in_hold_ms: 2_500,
            resume_rewind_ms: 1_000,
            bargein_teardown_timeout_ms: 2_000,
            stage_stall_timeout_ms: 60_000,
            watchdog_interval_ms: 1_000,
            max_stage_restarts: 3,
            stage_restart_window_ms: 60_000,
            max_consecutive_failures: 3,
        }
    }
}

impl Spec {
    /// Bytes (i16) in one VAD chunk.
    pub fn vad_chunk_bytes(&self) -> usize {
        self.input_sample_rate_hz as usize * self.vad_chunk_duration_ms as usize / 1000 * 2
    }

    /// Samples in the longest ASR segment.
    pub fn asr_chunk_samples(&self) -> usize {
        self.input_sample_rate_hz as usize * self.asr_chunk_duration_ms as usize / 1000
    }

    /// Samples in one output chunk.
    pub fn output_chunk_samples(&self) -> usize {
        self.output_sample_rate_hz as usize * self.output_chunk_duration_ms as usize / 1000
    }

    pub(crate) fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// Reject any value that would make a stage misbehave.
    pub fn validate(&self) -> VesperResult<()> {
        let bad = |m: &str| Err(Fault::ConfigInvalid(m.to_string()));
        if self.input_sample_rate_hz < 8_000 || self.output_sample_rate_hz < 8_000 {
            return bad("input/output_sample_rate_hz must be >= 8000");
        }
        if self.vad_chunk_bytes() == 0 {
            return bad("vad_chunk_duration_ms too small for input_sample_rate_hz");
        }
        if self.asr_chunk_samples() < self.vad_chunk_bytes() / 2 {
            return bad("asr_chunk_duration_ms must be >= vad_chunk_duration_ms");
        }
        if self.output_chunk_samples() == 0 {
            return bad("output_chunk_duration_ms too small for output_sample_rate_hz");
        }
        if self.output_lead_ms < self.output_chunk_duration_ms {
            return bad("output_lead_ms must be >= output_chunk_duration_ms");
        }
        if self.silence_timeout_ms == 0 {
            return bad("silence_timeout_ms must be > 0");
        }
        if self.pause_flush_ms == 0 || self.pause_flush_ms >= self.silence_timeout_ms {
            return bad("pause_flush_ms must be > 0 and < silence_timeout_ms");
        }
        if self.str_accumulator_min_len >= self.str_accumulator_max_len {
            return bad("str_accumulator_min_len must be < str_accumulator_max_len");
        }
        if self.tts_max_segment_chars < self.str_accumulator_max_len {
            return bad("tts_max_segment_chars must be >= str_accumulator_max_len");
        }
        if self.text_queue_capacity == 0
            || self.audio_out_queue_capacity == 0
            || self.output_queue_capacity == 0
            || self.event_queue_capacity < 64
        {
            return bad("queue capacities must be > 0 (event_queue_capacity >= 64)");
        }
        let deadlines = [
            self.vad_timeout_ms,
            self.stt_timeout_ms,
            self.llm_first_token_timeout_ms,
            self.llm_stall_timeout_ms,
            self.tts_timeout_ms,
            self.judge_timeout_ms,
            self.embed_timeout_ms,
            self.bargein_teardown_timeout_ms,
            self.watchdog_interval_ms,
            self.stage_restart_window_ms,
        ];
        if deadlines.contains(&0) {
            return bad("timeouts and intervals must be > 0");
        }
        if !(self.semantic_cache_threshold > 0.0 && self.semantic_cache_threshold <= 1.0) {
            return bad("semantic_cache_threshold must be in (0, 1]");
        }
        if self.stage_stall_timeout_ms <= self.longest_call_ms() {
            return bad(
                "stage_stall_timeout_ms must exceed the longest guarded call \
                 ((retry_attempts+1) × the largest per-call timeout)",
            );
        }
        if self.max_consecutive_failures == 0 {
            return bad("max_consecutive_failures must be > 0");
        }
        Ok(())
    }

    /// Worst-case time one provider call may legitimately take, retries included.
    fn longest_call_ms(&self) -> u64 {
        let per_call = [self.stt_timeout_ms, self.tts_timeout_ms, self.llm_first_token_timeout_ms]
            .into_iter()
            .max()
            .unwrap_or(0);
        (per_call + self.retry_backoff_ms) * (self.retry_attempts as u64 + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_valid() {
        Spec::default().validate().unwrap();
    }

    #[test]
    fn rejects_values_that_would_panic_stages() {
        for broken in [
            Spec { vad_chunk_duration_ms: 0, ..Spec::default() },
            Spec { text_queue_capacity: 0, ..Spec::default() },
            Spec { output_queue_capacity: 0, ..Spec::default() },
            Spec { str_accumulator_min_len: 200, ..Spec::default() },
            Spec { stt_timeout_ms: 0, ..Spec::default() },
            Spec { stage_stall_timeout_ms: 1_000, ..Spec::default() },
        ] {
            assert!(broken.validate().is_err(), "{broken:?}");
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        use serde::de::value::{Error, MapDeserializer};
        use serde::Deserialize;
        let typo = [("silence_timeout_mss", 5u64)];
        let r: Result<Spec, Error> = Spec::deserialize(MapDeserializer::new(typo.into_iter()));
        assert!(r.is_err());
    }
}
