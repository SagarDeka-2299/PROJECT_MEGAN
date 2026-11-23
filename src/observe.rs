//! # `observe` — the observability layer
//!
//! A session reports *what happens* as a stream of [`SessionEvent`]s. The
//! [`Observer`] sits between the session and every consumer: it stamps each
//! event with the time since the call started, folds the stream into a
//! [`Snapshot`] — *what is true right now* (phase, who is talking, each
//! stage's state, latencies, counters) — and fans both out to any number of
//! subscribers (a TUI, a WebSocket bridge, a logger). Everything is `serde`
//! serialisable, so another platform can consume it as JSON.
//!
//! ```text
//! NexusSession ── SessionEvent ──► Observer ──┬─► events()   : Stamped stream (broadcast)
//!                                             └─► snapshot() : latest Snapshot (watch)
//! ```

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::events::{CacheRoute, GatePath, Phase, SessionEvent, SessionEventRx};
use crate::session::InsertKind;

/// An event with its time since the call started and its position in the
/// call's event sequence (to join [`Observer::recent`] with live events).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stamped {
    pub seq: u64,
    pub t_ms: u64,
    pub event: SessionEvent,
}

/// The whole session at one instant.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    /// Time of the last event folded in.
    pub t_ms: u64,
    pub phase: Phase,
    pub user: User,
    pub asr: Asr,
    pub judge: Option<Ruling>,
    pub end_of_turn: Option<EndOfTurn>,
    pub llm: Llm,
    pub tts: Tts,
    /// The assistant's reply for the current turn so far.
    pub reply: String,
    /// What the external agent (the `Director`) has queued and is delivering.
    pub agent: Agent,
    /// The brain's semantic cache.
    pub cache: Cache,
    pub latency: Latency,
    pub counters: Counters,
    /// The latest warning or error.
    pub notice: Option<Notice>,
    /// Instants the latencies are measured from (internal, but state: a
    /// replay needs them).
    #[serde(default)]
    marks: Marks,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct User {
    /// The VAD hears speech.
    pub speaking: bool,
    /// Mic RMS of the latest VAD frame.
    pub level: f32,
    /// Silence left before the timeout ends the turn (while it runs).
    pub silence_left_ms: Option<u64>,
    /// What the user has said this turn (transcribed so far).
    pub said: String,
    /// Words heard while they speak, not yet transcribed for the turn.
    #[serde(default)]
    pub hearing: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Agent {
    /// Inserts waiting their turn.
    pub queued: usize,
    /// The insert being delivered.
    pub active: Option<InsertKind>,
    pub delivered: u64,
    /// Inserts cut off by an interruption.
    pub dropped: u64,
    /// Interruptions the agent made.
    pub interrupts: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    pub entries: usize,
    /// Cached answers delivered as they were.
    pub as_is: u64,
    /// Cached answers given to the LLM as context.
    pub as_context: u64,
    pub misses: u64,
    /// The latest lookup.
    pub last: Option<Lookup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lookup {
    pub t_ms: u64,
    pub score: f32,
    /// The cached question it matched.
    pub question: Option<String>,
    pub route: CacheRoute,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Asr {
    pub busy: bool,
}

/// The turn judge's latest word on the current utterance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ruling {
    pub t_ms: u64,
    #[serde(flatten)]
    pub outcome: Judgement,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Judgement {
    /// The turn is over: the reply starts now.
    Complete,
    /// The user will go on; `filler` was played meanwhile.
    NotDone { filler: Option<String> },
    /// The words made no sense; the user was asked to repeat.
    Garbled,
    /// The judge failed; the silence timer decides.
    Failed { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndOfTurn {
    pub t_ms: u64,
    pub path: GatePath,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Llm {
    pub streaming: bool,
    pub tokens: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Tts {
    pub busy: bool,
    /// Sentence of the current reply being (or last) synthesised.
    pub sentence: usize,
}

/// Latest turn's timings (ms). `None` until measured.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Latency {
    /// Last speech segment's transcription.
    pub asr: Option<u64>,
    /// User stopped speaking → end of turn decided (silence timeout or judge).
    pub turn_detect: Option<u64>,
    /// End of turn → first LLM token.
    pub llm_first_token: Option<u64>,
    /// End of turn → first reply audio queued.
    pub first_audio: Option<u64>,
    /// User stopped speaking → first reply audio: what the user waits.
    pub response: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Counters {
    pub turns: u64,
    pub barge_ins: u64,
    pub fillers: u64,
    pub judge_failures: u64,
    pub warnings: u64,
    pub errors: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notice {
    pub t_ms: u64,
    pub error: bool,
    pub text: String,
}

/// Instants the latencies are measured from.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Marks {
    asr_started: Option<u64>,
    /// The user's reply is still the one being generated (an insert ends it).
    reply_llm: bool,
    user_stopped: Option<u64>,
    end_of_turn: Option<u64>,
}

impl Snapshot {
    /// Fold one event (at `t_ms`) into the picture.
    pub fn apply(&mut self, t_ms: u64, ev: &SessionEvent) {
        self.t_ms = t_ms;
        match ev {
            SessionEvent::State(p) => {
                self.phase = *p;
                if *p != Phase::HearingUser {
                    self.user.silence_left_ms = None;
                }
            }
            SessionEvent::VadFrame { is_speech, rms, .. } => {
                if self.user.speaking && !is_speech {
                    self.marks.user_stopped = Some(t_ms);
                }
                self.user.speaking = *is_speech;
                self.user.level = *rms;
            }
            SessionEvent::SilenceCountdown { remaining_ms } => self.user.silence_left_ms = Some(*remaining_ms),
            SessionEvent::AsrBusy(busy) => {
                self.asr.busy = *busy;
                if *busy {
                    self.marks.asr_started = Some(t_ms);
                } else {
                    self.latency.asr = since(self.marks.asr_started, t_ms);
                }
            }
            SessionEvent::UserHearing(text) => self.user.hearing.clone_from(text),
            SessionEvent::UserTranscript(text) => {
                self.user.hearing.clear();
                if !self.user.said.is_empty() {
                    self.user.said.push(' ');
                }
                self.user.said.push_str(text);
            }
            SessionEvent::TurnJudged { complete, filler, garbled } => {
                let outcome = match (*garbled, *complete) {
                    (true, _) => Judgement::Garbled,
                    (false, true) => Judgement::Complete,
                    (false, false) => Judgement::NotDone { filler: filler.clone() },
                };
                if !complete && filler.is_some() {
                    self.counters.fillers += 1;
                }
                self.judge = Some(Ruling { t_ms, outcome });
            }
            SessionEvent::TurnJudgeFailed(reason) => {
                self.counters.judge_failures += 1;
                self.judge = Some(Ruling { t_ms, outcome: Judgement::Failed { reason: reason.clone() } });
            }
            SessionEvent::GateFired { path } => {
                self.end_of_turn = Some(EndOfTurn { t_ms, path: *path });
                self.counters.turns += 1;
                self.marks.end_of_turn = Some(t_ms);
                self.marks.reply_llm = true;
                self.latency = Latency { asr: self.latency.asr, turn_detect: since(self.marks.user_stopped, t_ms), ..Latency::default() };
                self.user.said.clear();
                self.reply.clear();
                self.llm.tokens = 0;
                self.tts.sentence = 0;
            }
            SessionEvent::LlmStreaming(on) => self.llm.streaming = *on,
            SessionEvent::LlmTokenCount(n) => self.llm.tokens = *n,
            SessionEvent::AssistantToken(tok) => {
                if self.latency.llm_first_token.is_none() && self.marks.reply_llm {
                    self.latency.llm_first_token = since(self.marks.end_of_turn, t_ms);
                }
                self.reply.push_str(tok);
            }
            SessionEvent::AssistantSentence(_) => {}
            SessionEvent::TtsActive { sentence_idx, .. } => {
                self.tts.busy = true;
                self.tts.sentence = *sentence_idx;
            }
            SessionEvent::TtsSynthesized { .. } => self.tts.busy = false,
            SessionEvent::PlaybackQueued { .. } => {
                // Only reply audio counts (a filler plays before the turn ends).
                if self.latency.first_audio.is_none() && self.marks.end_of_turn.is_some() && self.phase == Phase::Speaking {
                    self.latency.first_audio = since(self.marks.end_of_turn, t_ms);
                    self.latency.response = since(self.marks.user_stopped, t_ms);
                }
            }
            SessionEvent::PlaybackHeld => self.notice(t_ms, false, "paused — checking whether that was speech".into()),
            SessionEvent::PlaybackResumed => self.notice(t_ms, false, "not speech — resumed where it stopped".into()),
            SessionEvent::FillerHeard { text, score } => self.notice(t_ms, false, format!("filler “{text}” ({score:.2}) — kept talking")),
            SessionEvent::TranscriptEmpty | SessionEvent::StateInspected { .. } | SessionEvent::StateVariableSet { .. } | SessionEvent::StateChanged { .. }
            | SessionEvent::StateWork { .. }
            | SessionEvent::StateShown { .. }
            | SessionEvent::StateVariableRefused { .. }
            | SessionEvent::StateVariableCleared { .. }
            | SessionEvent::StateCorrected { .. }
            | SessionEvent::StateReadBack { .. }
            | SessionEvent::StateConfirmed { .. } | SessionEvent::ConversationEnded { .. } | SessionEvent::Aside { .. } | SessionEvent::CompactionStarted { .. } | SessionEvent::MicStarted | SessionEvent::TurnJudging | SessionEvent::TtsTextStarted { .. } | SessionEvent::PhraseSaid { .. } => {}
            SessionEvent::CompactionDone { ok: false, .. } => self.notice(t_ms, false, "summarising older turns failed — retried next turn".into()),
            SessionEvent::CompactionDone { .. } => {}
            SessionEvent::EventsShed { count } => self.notice(t_ms, false, format!("{count} telemetry events dropped (the observer fell behind)")),
            SessionEvent::BargeIn => {
                self.counters.barge_ins += 1;
                self.marks.end_of_turn = None;
                self.tts.busy = false;
            }
            SessionEvent::AgentInterrupt => self.agent.interrupts += 1,
            SessionEvent::CacheLookup { score, question, route } => {
                match route {
                    CacheRoute::AsIs => self.cache.as_is += 1,
                    CacheRoute::AsContext => self.cache.as_context += 1,
                    CacheRoute::Miss => self.cache.misses += 1,
                }
                self.cache.last = Some(Lookup { t_ms, score: *score, question: question.clone(), route: *route });
            }
            SessionEvent::CacheUpdated { entries } => self.cache.entries = *entries,
            SessionEvent::InsertQueued { .. } => self.agent.queued += 1,
            SessionEvent::InsertStarted { kind, .. } => {
                self.marks.reply_llm = false; // its tokens are not the user's reply
                self.agent.queued = self.agent.queued.saturating_sub(1);
                self.agent.active = Some(*kind);
                if *kind == InsertKind::Event {
                    // An event's reply is a new reply (latency stays per user turn).
                    self.reply.clear();
                    self.llm.tokens = 0;
                }
            }
            SessionEvent::InsertDelivered { .. } => {
                self.agent.delivered += 1;
                self.agent.active = None;
            }
            SessionEvent::InsertDropped { .. } => {
                self.agent.dropped += 1;
                self.agent.active = None;
            }
            SessionEvent::Warn(text) => self.notice(t_ms, false, text.clone()),
            SessionEvent::ProviderFailover { slot, reason, .. } => self.notice(t_ms, false, format!("{slot} failed over: {reason}")),
            SessionEvent::StageRestarted { stage } => self.notice(t_ms, false, format!("stage {stage} restarted")),
            SessionEvent::Error(text) | SessionEvent::Fatal(text) => self.notice(t_ms, true, text.clone()),
        }
    }

    fn notice(&mut self, t_ms: u64, error: bool, text: String) {
        if error {
            self.counters.errors += 1;
        } else {
            self.counters.warnings += 1;
        }
        self.notice = Some(Notice { t_ms, error, text });
    }
}

fn since(mark: Option<u64>, now: u64) -> Option<u64> {
    mark.map(|m| now.saturating_sub(m))
}

/// Fans one session's events out to any number of observers. Cheap to clone.
#[derive(Clone)]
pub struct Observer {
    started: Instant,
    events: broadcast::Sender<Stamped>,
    snapshot: watch::Sender<Snapshot>,
    recent: Arc<Mutex<VecDeque<Stamped>>>,
}

/// Lifecycle events kept for observers that join mid-call.
const RECENT: usize = 2_000;

/// Events a slow subscriber may fall behind by before it skips ahead.
const BACKLOG: usize = 4096;

impl Observer {
    /// Take over the session's event stream (must be called inside a Tokio
    /// runtime). The fold task ends when the session does.
    pub fn spawn(rx: SessionEventRx) -> Self {
        Self::spawn_at(rx, Instant::now())
    }

    /// [`Self::spawn`], timing events from `started` (shared with a recording).
    pub fn spawn_at(rx: SessionEventRx, started: Instant) -> Self {
        Self::spawn_listening(rx, started).0
    }

    /// As [`Self::spawn_at`], with a receiver that misses nothing: the session
    /// already runs, and it may speak first.
    pub fn spawn_listening(mut rx: SessionEventRx, started: Instant) -> (Self, broadcast::Receiver<Stamped>) {
        let (events, first) = broadcast::channel(BACKLOG);
        let snapshot = watch::Sender::new(Snapshot::default());
        let recent: Arc<Mutex<VecDeque<Stamped>>> = Arc::default();
        let (tx, snap, keep) = (events.clone(), snapshot.clone(), recent.clone());
        tokio::spawn(async move {
            let mut seq = 0u64;
            while let Some(event) = rx.recv().await {
                seq += 1;
                let t_ms = started.elapsed().as_millis() as u64;
                snap.send_modify(|s| s.apply(t_ms, &event));
                let stamped = Stamped { seq, t_ms, event };
                if !stamped.event.sheddable() {
                    let mut keep = keep.lock().unwrap_or_else(|p| p.into_inner());
                    if keep.len() == RECENT {
                        keep.pop_front();
                    }
                    keep.push_back(stamped.clone());
                }
                let _ = tx.send(stamped);
            }
        });
        (Self { started, events, snapshot, recent }, first)
    }

    /// The call's lifecycle events so far (the last [`RECENT`]), for an
    /// observer joining mid-call. Subscribe to [`Self::events`] *first*, then
    /// skip live events whose `seq` is not above the last one here.
    pub fn recent(&self) -> Vec<Stamped> {
        self.recent.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
    }

    /// Every event from now on.
    pub fn events(&self) -> broadcast::Receiver<Stamped> {
        self.events.subscribe()
    }

    /// The latest snapshot (changes on every event).
    pub fn snapshot(&self) -> watch::Receiver<Snapshot> {
        self.snapshot.subscribe()
    }

    /// Current time on the snapshot clock.
    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(events: &[(u64, SessionEvent)]) -> Snapshot {
        let mut s = Snapshot::default();
        for (t, e) in events {
            s.apply(*t, e);
        }
        s
    }

    #[test]
    fn a_turn_yields_its_latencies() {
        use SessionEvent::*;
        let s = fold(&[
            (0, State(Phase::HearingUser)),
            (0, VadFrame { is_speech: true, other: false, rms: 0.2, audio_ms: 0 }),
            (1_000, VadFrame { is_speech: false, other: false, rms: 0.0, audio_ms: 0 }),
            (1_250, AsrBusy(true)),
            (1_550, AsrBusy(false)),
            (1_550, UserTranscript("what time is it".into())),
            (1_900, GateFired { path: GatePath::Fast }),
            (1_900, State(Phase::Thinking)),
            (2_300, AssistantToken("It's".into())),
            (2_600, State(Phase::Speaking)),
            (2_650, PlaybackQueued { bytes: 640, total_so_far: 640, level: 0.1 }),
        ]);
        let l = &s.latency;
        assert_eq!((l.asr, l.turn_detect, l.llm_first_token, l.first_audio, l.response), (Some(300), Some(900), Some(400), Some(750), Some(1_650)));
        assert_eq!(s.counters.turns, 1);
        assert_eq!(s.reply, "It's");
        assert!(s.user.said.is_empty(), "the utterance moved on to the brain");
        assert!(serde_json::to_string(&s).unwrap().contains("\"phase\":\"speaking\""));
    }

    #[test]
    fn an_inserted_events_tokens_are_not_the_turns_llm_latency() {
        use SessionEvent::*;
        use crate::session::InsertKind;
        let s = fold(&[
            (0, GateFired { path: GatePath::Slow }),
            (300, InsertStarted { kind: InsertKind::Event, text: "taxi".into() }),
            (900, AssistantToken("Your taxi".into())),
        ]);
        assert_eq!(s.latency.llm_first_token, None, "a cached answer made no LLM call for the turn");
    }

    #[test]
    fn filler_audio_is_not_reply_latency() {
        use SessionEvent::*;
        let s = fold(&[
            (0, VadFrame { is_speech: true, other: false, rms: 0.2, audio_ms: 0 }),
            (500, VadFrame { is_speech: false, other: false, rms: 0.0, audio_ms: 0 }),
            (900, TurnJudged { complete: false, filler: Some("Go on.".into()), garbled: false }),
            (950, PlaybackQueued { bytes: 640, total_so_far: 640, level: 0.1 }),
        ]);
        assert_eq!(s.latency.first_audio, None);
        assert_eq!(s.counters.fillers, 1);
    }
}
