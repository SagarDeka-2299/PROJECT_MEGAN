//! # `events` — `SessionEvent` outbound stream + phase tracking
//!
//! The session reports what it is doing on one **bounded** channel so a
//! consumer (TUI, WebSocket adapter, logger) can observe transcripts, tokens,
//! lifecycle phases and failures without reaching into stage tasks.
//!
//! Back-pressure policy: high-rate telemetry (VAD frames, countdowns, tokens,
//! playback counters) is shed first when the consumer falls behind; lifecycle
//! events keep a reserved slice of the buffer so a slow UI never misses a
//! phase change, barge-in or error.

use std::sync::{Arc, Mutex};

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::session::InsertKind;

/// What ended the user's turn (either one wakes the brain).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatePath {
    /// The silence timer expired.
    Slow,
    /// The turn judge ruled the turn complete.
    Fast,
    /// Not complete, but the user went quiet after the filler: the LLM asks
    /// them to go on (it does not answer the half question).
    Unfinished,
}

impl GatePath {
    pub fn label(self) -> &'static str {
        match self {
            GatePath::Slow => "slow",
            GatePath::Fast => "fast",
            GatePath::Unfinished => "unfinished",
        }
    }
}

/// What became of a semantic-cache lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheRoute {
    /// Nothing close enough: the LLM answers on its own.
    Miss,
    /// System 1 approved the cached answer: delivered as it is, no LLM.
    AsIs,
    /// The cached answer went to the LLM as context.
    AsContext,
}

/// One observable event from a running session. Serialises as
/// `{"type": "user_transcript", "data": "…"}` for external observers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SessionEvent {
    // ── Lifecycle ──────────────────────────────────────────────────────────
    /// Coarse phase transition (always a legal edge of [`Phase`]).
    State(Phase),
    /// ASR finished one utterance segment.
    UserTranscript(String),
    /// One streamed LLM token.
    AssistantToken(String),
    /// One sentence split off for synthesis.
    AssistantSentence(String),
    /// The user spoke over the agent; the turn was cancelled and queued audio
    /// dropped. Consumers must flush any audio they still buffer.
    BargeIn,
    /// Sound over the agent: playback stopped (consumers flush what they
    /// buffer, as for `BargeIn`) until the sound is transcribed. Followed by
    /// `BargeIn` (it was speech) or `PlaybackResumed` (it was not).
    PlaybackHeld,
    /// The sound that paused the agent had no words: the reply goes on from
    /// where it stopped (resent audio follows; nothing is synthesised twice).
    PlaybackResumed,
    /// A sound over the agent matched one of the user's fillers: it keeps
    /// talking (nothing was paused).
    FillerHeard { text: String, score: f32 },
    /// A recoverable failure (after retries/fallbacks). The session continues.
    Error(String),
    /// A non-fatal notice worth surfacing (e.g. TTS returned no audio).
    Warn(String),
    /// A provider failed and the next one in the chain took over.
    ProviderFailover { slot: Cow<'static, str>, from: usize, to: usize, reason: String },
    /// An external agent cut the assistant off (always follows `BargeIn`).
    AgentInterrupt,
    /// An external agent queued an insert.
    InsertQueued { kind: InsertKind },
    /// An insert started: an event's text, a speech's text, or empty for a sound.
    InsertStarted { kind: InsertKind, text: String },
    /// An insert was delivered in full.
    InsertDelivered { kind: InsertKind },
    /// An insert in progress was cut off by an interruption (it is not retried).
    InsertDropped { kind: InsertKind },
    /// The brain looked the user's query up in the semantic cache: the best
    /// match's `score`, the cached `question` it matched (if any) and how
    /// system 1 routed it.
    CacheLookup { score: f32, question: Option<String>, route: CacheRoute },
    /// The semantic cache changed (an external brain taught or cleared it).
    CacheUpdated { entries: usize },
    /// The supervisor restarted a crashed or stalled stage.
    StageRestarted { stage: Cow<'static, str> },
    /// The session gave up (error budget or restart budget exhausted). It is
    /// shutting down; the consumer should end the call.
    Fatal(String),

    // ── Telemetry (sheddable) ─────────────────────────────────────────────
    /// `audio_ms`: where the chunk's audio starts in the mic stream (ms
    /// since [`SessionEvent::MicStarted`]); the event itself comes when the
    /// VAD decided, which for a windowed VAD is later.
    /// `other`: a voice was heard that is not the user's (a speaker gate
    /// told it apart; never set with `is_speech`).
    VadFrame {
        is_speech: bool,
        #[serde(default)]
        other: bool,
        rms: f32,
        #[serde(default)]
        audio_ms: u64,
    },
    /// The words heard so far while the user speaks (streaming STT); the
    /// final text follows as `UserTranscript`. Empty: nothing pending.
    UserHearing(String),
    /// The turn judge (system 1) ruled on the user's utterance so far
    /// (`garbled`: the words made no sense; the user is asked to repeat).
    TurnJudged {
        complete: bool,
        filler: Option<String>,
        #[serde(default)]
        garbled: bool,
    },
    /// The turn judge failed (timeout, provider error); the silence timer
    /// still ends the turn.
    TurnJudgeFailed(String),
    SilenceCountdown { remaining_ms: u64 },
    AsrBusy(bool),
    GateFired { path: GatePath },
    LlmStreaming(bool),
    LlmTokenCount(usize),
    TtsActive { sentence_idx: usize, chars: usize },
    /// `cached`: replayed from the phrase cache, no TTS call.
    TtsSynthesized { sentence_idx: usize, samples: usize, cached: bool },
    /// `level`: RMS of the chunk (for level meters and waveforms).
    PlaybackQueued { bytes: usize, total_so_far: u64, level: f32 },
    /// The user said `said` over the answer, which went on, `ago_ms` before
    /// this event. `heard`: the answer up to that moment, where the
    /// conversation splits around it — `None` when that point is not exactly
    /// known (no word timings): the aside then goes after the answer.
    Aside { said: String, heard: Option<String>, ago_ms: u64 },
    /// The voice gate split the mic into voices (one hop): each voice's
    /// level, and which one is the user's (`None`: none was).
    /// `audio_ms`/`hop_ms`: the hop's audio in the mic stream (as for `VadFrame`).
    VoicesSplit {
        levels: Vec<f32>,
        user: Option<usize>,
        #[serde(default)]
        audio_ms: u64,
        #[serde(default)]
        hop_ms: u64,
    },
    /// The mic's first audio reached the session: time 0 of `audio_ms`.
    MicStarted,
    /// A voice that takes tokens got the first words of sentence
    /// `sentence_idx` (the rest follow as the LLM writes them; `TtsActive`
    /// when the sentence is flushed to be spoken).
    TtsTextStarted { sentence_idx: usize },
    /// The turn judge (system 1) was asked whether the user's turn is over
    /// (its answer: `TurnJudged`, or `TurnJudgeFailed`).
    TurnJudging,
    /// A phrase from the turn judge — a filler ("Mm-hmm."), a nudge or a
    /// repair — is said as a turn of its own (not part of the conversation
    /// the LLM sees).
    PhraseSaid { text: String },
    /// The context engine began folding its oldest `turns` into the rolling
    /// summary (in the background; the conversation goes on)…
    CompactionStarted { turns: usize },
    /// …and finished (`ok: false`: it failed and is retried next turn).
    CompactionDone { turns: usize, ok: bool },
    /// System 1 on the user's words, for the conversation state.
    StateInspected { mentioned: Vec<String>, off_topic: bool, held: Vec<String> },
    /// The LLM set a conversation variable.
    StateVariableSet { name: String, value: String },
    /// One piece of a fork's work finished (`reused`: its inputs had not changed).
    StateWork { name: String, ok: bool, reused: bool, ms: u64 },
    /// The user would not give a variable, or does not know it.
    StateVariableRefused { name: String, status: String, required: bool },
    /// A variable's value no longer applies.
    StateVariableCleared { name: String, reason: String },
    /// The conversation moved to another state.
    StateChanged { from: String, to: String, reason: String },
    /// A value changed and the decisions were replayed: `kept` still stand, and
    /// `superseded` do not, if one flipped (`back_to`: where the call went).
    StateCorrected { name: String, old: String, new: String, back_to: Option<String>, kept: usize, superseded: Vec<String>, cleared: Vec<String> },
    /// Read aloud, for the user to confirm before the state can be left.
    StateReadBack { text: String },
    /// The user said yes to the read-back.
    StateConfirmed { state: String },
    /// The conversation reached its end, and what it had to say has played.
    ConversationEnded { success: bool, reason: String },
    /// `count` telemetry events were dropped just before this (the consumer
    /// fell behind): a recording shows exactly where it has a gap.
    EventsShed { count: u64 },
}

impl SessionEvent {
    /// High-rate telemetry that may be dropped under back-pressure.
    pub(crate) fn sheddable(&self) -> bool {
        matches!(
            self,
            SessionEvent::VadFrame { .. }
                | SessionEvent::SilenceCountdown { .. }
                | SessionEvent::AssistantToken(_)
                | SessionEvent::LlmTokenCount(_)
                | SessionEvent::PlaybackQueued { .. }
                | SessionEvent::TtsActive { .. }
                | SessionEvent::TtsSynthesized { .. }
                | SessionEvent::AsrBusy(_)
                | SessionEvent::UserHearing(_)
                | SessionEvent::VoicesSplit { .. }
        )
    }
}

/// Coarse session phase that drives consumer UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Waiting for the user.
    #[default]
    Listening,
    /// VAD reports speech.
    HearingUser,
    /// The gate fired; the LLM is working.
    Thinking,
    /// Assistant audio is being produced / played.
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

    /// The legal state graph: `Listening → HearingUser → Thinking → Speaking →
    /// Listening`, plus barge-in returns and the gate firing straight from
    /// `Listening` (ASR finished after the silence flush).
    pub fn can_transition_to(self, next: Phase) -> bool {
        use Phase::*;
        self == next
            || matches!(
                (self, next),
                (Listening, HearingUser)
                    | (Listening, Thinking)
                    | (HearingUser, Listening)
                    | (HearingUser, Thinking)
                    | (Thinking, Speaking)
                    | (Thinking, Listening)
                    | (Thinking, HearingUser)
                    | (Speaking, Listening)
                    | (Speaking, HearingUser)
            )
    }
}

/// Cloneable event sink shared by all stages. Also owns the single phase
/// tracker so every phase change is validated and de-duplicated in one place.
#[derive(Clone)]
pub struct Events {
    tx: mpsc::Sender<SessionEvent>,
    reserve: usize,
    phase: Arc<Mutex<Phase>>,
    /// Events dropped since the last one sent (reported as [`SessionEvent::EventsShed`]).
    shed: Arc<std::sync::atomic::AtomicU64>,
}

/// Receiver side, handed to the consumer in `SessionIo`.
pub type SessionEventRx = mpsc::Receiver<SessionEvent>;

impl Events {
    pub fn channel(capacity: usize) -> (Self, SessionEventRx) {
        let (tx, rx) = mpsc::channel(capacity);
        let events = Self {
            tx,
            reserve: capacity / 4,
            phase: Arc::new(Mutex::new(Phase::Listening)),
            shed: Arc::default(),
        };
        (events, rx)
    }

    /// Send without blocking. Telemetry is shed when less than a quarter of
    /// the buffer is free; lifecycle events use the reserved quarter.
    pub fn emit(&self, ev: SessionEvent) {
        use std::sync::atomic::Ordering::Relaxed;
        if ev.sheddable() && self.tx.capacity() <= self.reserve {
            self.shed.fetch_add(1, Relaxed);
            return;
        }
        let count = self.shed.swap(0, Relaxed);
        if count > 0 && self.tx.try_send(SessionEvent::EventsShed { count }).is_err() {
            self.shed.fetch_add(count, Relaxed);
        }
        if self.tx.try_send(ev).is_err() {
            self.shed.fetch_add(1, Relaxed);
        }
    }

    /// Move to `next` if it is a legal, different phase; emit it once.
    pub fn phase(&self, next: Phase) {
        let mut cur = self.phase.lock().unwrap_or_else(|p| p.into_inner());
        if *cur != next && cur.can_transition_to(next) {
            *cur = next;
            drop(cur);
            self.emit(SessionEvent::State(next));
        }
    }

    pub fn current_phase(&self) -> Phase {
        *self.phase.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Phase::*;

    #[test]
    fn phase_graph() {
        assert!(Listening.can_transition_to(HearingUser));
        assert!(HearingUser.can_transition_to(Thinking));
        assert!(Thinking.can_transition_to(Speaking));
        assert!(Speaking.can_transition_to(HearingUser));
        assert!(!Listening.can_transition_to(Speaking));
        assert!(!HearingUser.can_transition_to(Speaking));
    }

    #[tokio::test]
    async fn phase_tracker_dedupes_and_blocks_illegal_edges() {
        let (ev, mut rx) = Events::channel(64);
        ev.phase(Listening); // same phase → nothing
        ev.phase(Speaking); // illegal from Listening → nothing
        ev.phase(HearingUser);
        ev.phase(HearingUser);
        drop(ev);
        let mut got = vec![];
        while let Some(e) = rx.recv().await {
            got.push(format!("{e:?}"));
        }
        assert_eq!(got, vec!["State(HearingUser)"]);
    }

    #[tokio::test]
    async fn telemetry_is_shed_but_lifecycle_kept_under_backpressure() {
        let (ev, mut rx) = Events::channel(64);
        for _ in 0..200 {
            ev.emit(SessionEvent::VadFrame { is_speech: false, other: false, rms: 0.0, audio_ms: 0 });
        }
        ev.emit(SessionEvent::BargeIn);
        drop(ev);
        let mut frames = 0;
        let mut barge = false;
        while let Some(e) = rx.recv().await {
            match e {
                SessionEvent::VadFrame { .. } => frames += 1,
                SessionEvent::BargeIn => barge = true,
                _ => {}
            }
        }
        assert!(frames <= 48, "telemetry not shed: {frames}");
        assert!(barge, "lifecycle event lost");
    }
}
