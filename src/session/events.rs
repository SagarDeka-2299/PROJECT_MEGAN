//! # `session::events` — `SessionEvent` outbound stream
//!
//! The session emits a structured event stream so a consumer (the TUI, a
//! WebSocket adapter, anything else) can observe transcripts, assistant
//! tokens / sentences, lifecycle state changes, and barge-in signals
//! without poking inside the pipeline's stage tasks.
//!
//! Events are unbounded — the consumer must keep up. In practice the rate
//! is at most a few hundred events per second during streaming TTS, which
//! is well below any reasonable consumer's drain rate.

use tokio::sync::mpsc;

/// Which path fired the [`crate::stages::verdict::verdict_loop`]:
/// slow (silence timer + ASR done), fast (audio EOU + text EOU + ASR done),
/// or both simultaneously.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatePath {
    Slow,
    Fast,
    Both,
}

impl GatePath {
    pub fn label(self) -> &'static str {
        match self {
            GatePath::Slow => "slow",
            GatePath::Fast => "fast",
            GatePath::Both => "both",
        }
    }
}

/// One observable event from a running [`crate::session::NexusSession`].
#[derive(Debug, Clone)]
pub enum SessionEvent {
    // ── Lifecycle ──────────────────────────────────────────────────────────

    /// High-level lifecycle state transition.
    State(Phase),

    /// ASR returned a finalised transcript for one user utterance.
    UserTranscript(String),

    /// LLM streamed one token of the current assistant reply. Multiple
    /// tokens combine into one [`SessionEvent::AssistantSentence`] when
    /// the sentence splitter emits.
    AssistantToken(String),

    /// One complete sentence of the assistant reply has been split off
    /// by the sentence accumulator and queued for TTS synthesis.
    AssistantSentence(String),

    /// [`crate::interrupt::Halt::barge_in`] fired — the user
    /// began speaking while VESPER was talking, so the in-flight
    /// oracle + TTS + playback queues were drained.
    BargeIn,

    /// A stage hit a non-fatal error. The session keeps running.
    Error(String),

    // ── Per-stage live progress (lane indicators in the TUI) ──────────────

    /// VAD verdict for one chunk. Emitted on every fixed-size frame
    /// `pulse` evaluates (~33 Hz at 30 ms frames).
    VadFrame { is_speech: bool, rms: f32 },

    /// Audio end-of-utterance detector probability for the rolling tail
    /// of speech audio. Emitted once per detector dispatch (~5 Hz).
    AudioEou { prob: f32, threshold: f32 },

    /// Emitted once per session, before any prediction runs, when a real
    /// audio turn-detector is wired up (i.e. not the stub). Lets the TUI
    /// render "armed/listening" instead of "off" before the user has spoken.
    AudioEouArmed { threshold: f32 },

    /// Text end-of-utterance detector probability after each STT update.
    TextEou { prob: f32, threshold: f32 },

    /// Same as [`SessionEvent::AudioEouArmed`] but for the text detector.
    /// Emitted once per session when a real text turn-detector is configured.
    TextEouArmed { threshold: f32 },

    /// Time remaining (ms) on the silence timer before `pulse`
    /// flushes the accumulated speech segment. Emitted on every chunk
    /// while the timer is armed.
    SilenceCountdown { remaining_ms: u64 },

    /// ASR is actively transcribing a segment (`true`) or idle (`false`).
    AsrBusy(bool),

    /// [`crate::stages::verdict::verdict_loop`] fired and
    /// woke oracle. `path` indicates which condition tripped it.
    GateFired { path: GatePath },

    /// LLM streaming started (`true`) or finished (`false`).
    LlmStreaming(bool),

    /// Running count of tokens emitted by the LLM for the current reply.
    LlmTokenCount(usize),

    /// TTS is synthesising one sentence (index + char count). Emitted
    /// before the `tts.synthesize` call.
    TtsActive { sentence_idx: usize, chars: usize },

    /// TTS finished synthesising; reports how many samples came back.
    /// `samples == 0` indicates the provider returned nothing — usually
    /// paired with a [`SessionEvent::Warn`] right before.
    TtsSynthesized { sentence_idx: usize, samples: usize },

    /// `echo_loop` forwarded one audio chunk towards the speaker
    /// sink. `total_so_far` is a session-lifetime byte counter so the
    /// consumer can show "is audio actually reaching the speaker?".
    PlaybackQueued { bytes: usize, total_so_far: u64 },

    // ── Silent-drop diagnostics ────────────────────────────────────────────

    /// Non-fatal warning a stage wants to surface to the UI without
    /// breaking the pipeline (e.g. "TTS returned 0 samples for sentence
    /// X"). Distinct from `Error` because the session keeps progressing.
    Warn(String),
}

/// Coarse-grained session state that drives consumer-side UI affordances
/// (status banners, mute gates, waveform colors).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Mic active, no speech detected yet — waiting for the user.
    Listening,
    /// VAD reports speech; ASR is accumulating audio for transcription.
    HearingUser,
    /// [`crate::stages::verdict::verdict_loop`] has fired
    /// and the LLM is producing tokens (or running a tool, etc.).
    Thinking,
    /// TTS is producing audio for the assistant reply. While in this
    /// state, an external half-duplex gate may mute the mic so the
    /// speaker output doesn't loop back into the VAD.
    Speaking,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Listening => "Listening",
            Phase::HearingUser => "HearingUser",
            Phase::Thinking => "Thinking",
            Phase::Speaking => "Speaking",
        }
    }

    /// Whether moving from `self` to `next` is a legal turn transition.
    ///
    /// The data plane (typed channels) is the source of truth for *what*
    /// happens; this is the single place that documents the *allowed* coarse
    /// state graph so new features have one spec to reason against. Staying in
    /// the same phase is always legal (idempotent re-emits). The forward path
    /// is `Listening → HearingUser → Thinking → Speaking → Listening`; barge-in
    /// can always return to `Listening`/`HearingUser` from a later phase, and
    /// the gate may fire straight from `Listening` (when ASR finishes after the
    /// silence flush already dropped us back to `Listening`).
    pub fn can_transition_to(self, next: Phase) -> bool {
        use Phase::*;
        if self == next {
            return true;
        }
        match (self, next) {
            (Listening, HearingUser) | (Listening, Thinking) => true,
            (HearingUser, Listening) | (HearingUser, Thinking) => true,
            (Thinking, Speaking) | (Thinking, Listening) | (Thinking, HearingUser) => true,
            (Speaking, Listening) | (Speaking, HearingUser) => true,
            _ => false,
        }
    }

    /// Guarded transition: returns `next` if [`can_transition_to`] allows it,
    /// otherwise keeps `self` (the illegal transition is a no-op). Use this when
    /// a stage wants to advance the phase without risking an out-of-graph jump.
    ///
    /// [`can_transition_to`]: Phase::can_transition_to
    #[must_use]
    pub fn transition(self, next: Phase) -> Phase {
        if self.can_transition_to(next) {
            next
        } else {
            self
        }
    }
}

/// Sender side of the event stream — cloned into each stage task that
/// observes something worth surfacing.
pub type SessionEventTx = mpsc::UnboundedSender<SessionEvent>;

/// Receiver side — exposed once via [`crate::session::NexusSession`].
pub type SessionEventRx = mpsc::UnboundedReceiver<SessionEvent>;

/// Convenience helper for stages: send the event, ignore the result.
/// Dropping events when the consumer has gone away is intentional —
/// the session continues running for its other observers (logs, etc.).
#[inline]
pub fn emit(tx: &Option<SessionEventTx>, ev: SessionEvent) {
    if let Some(tx) = tx.as_ref() {
        let _ = tx.send(ev);
    }
}

#[cfg(test)]
mod phase_tests {
    use super::Phase::*;

    #[test]
    fn forward_path_is_legal() {
        assert!(Listening.can_transition_to(HearingUser));
        assert!(HearingUser.can_transition_to(Thinking));
        assert!(Thinking.can_transition_to(Speaking));
        assert!(Speaking.can_transition_to(Listening));
    }

    #[test]
    fn barge_in_returns_are_legal() {
        // User interrupts a reply (Speaking) by speaking again.
        assert!(Speaking.can_transition_to(HearingUser));
        // Thinking aborted by barge-in drops back to listening.
        assert!(Thinking.can_transition_to(Listening));
        // Gate may fire straight from Listening (ASR finished post silence-flush).
        assert!(Listening.can_transition_to(Thinking));
    }

    #[test]
    fn illegal_jumps_are_rejected_and_guarded() {
        // Can't speak without thinking first.
        assert!(!HearingUser.can_transition_to(Speaking));
        assert!(!Listening.can_transition_to(Speaking));
        // Guarded transition keeps the current phase on an illegal jump.
        assert_eq!(Listening.transition(Speaking), Listening);
        // ...and advances on a legal one.
        assert_eq!(Thinking.transition(Speaking), Speaking);
    }

    #[test]
    fn same_phase_is_idempotent() {
        for p in [Listening, HearingUser, Thinking, Speaking] {
            assert!(p.can_transition_to(p));
            assert_eq!(p.transition(p), p);
        }
    }
}
