//! Call-history persistence. Each call is one JSON file under
//! `$XDG_DATA_HOME/vesper/history/<id>.json` (or the platform
//! equivalent via the `dirs` crate).

use std::fs;
use std::path::PathBuf;

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper::{InsertKind, Phase, SessionEvent};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    User,
    Assistant,
    /// An external agent's interrupt or insert.
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub at: DateTime<Utc>,
    pub speaker: Speaker,
    pub text: String,
    /// The user barged in on this reply (the text is what was generated).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    /// Said over a reply that went on (the reply continues after it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aside: bool,
    /// An aside whose place in the reply is not exactly known: shown after
    /// the reply (its time, `from_ms`, says when it was said).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub floating: bool,
    /// A phrase from the turn judge (a filler like "Mm-hmm.", a nudge, a
    /// repair), said while the user's turn was still open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filler: bool,
    /// When it was heard, in ms from the call's start (and its recording's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_ms: Option<u64>,
}

impl TranscriptEntry {
    fn new(speaker: Speaker, text: String) -> Self {
        Self { at: Utc::now(), speaker, text, interrupted: false, aside: false, floating: false, filler: false, from_ms: None, to_ms: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRecord {
    pub id: Uuid,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub stt_backend: String,
    pub tts_backend: String,
    pub llm_backend: String,
    pub vad_backend: String,
    pub transcript: Vec<TranscriptEntry>,
    /// Each answered turn's latency (ms), in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub latencies: Vec<vesper::observe::Latency>,
    /// The agent it was: its id and name then.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// The call flow it followed (none: an open conversation), as it was then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<serde_json::Value>,
    /// How its audio travelled: `local`, `browser`, `webrtc` or `phone`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    /// A phone call's direction: `inbound` or `outbound`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub direction: String,
    /// The other party, when there is one to name (a phone number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// Who asked for it, when not a person at the web app (e.g. `mcp:claude-code`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    /// The call as the web app sees it, for [`Self::latencies`].
    #[serde(skip)]
    seen: vesper::Snapshot,
    /// When the user began speaking (the next user line starts there).
    #[serde(skip)]
    hearing_from: Option<u64>,
    /// The flow's variables as the call has filled them so far (tools read them).
    #[serde(skip)]
    pub state: std::collections::BTreeMap<String, String>,
}


impl CallRecord {
    pub fn new(stt: String, tts: String, llm: String, vad: String) -> Self {
        Self::with_id(Uuid::new_v4(), stt, tts, llm, vad)
    }

    /// A record for call `id` (the same id its provider traces carry).
    pub fn with_id(id: Uuid, stt: String, tts: String, llm: String, vad: String) -> Self {
        Self {
            id,
            started_at: Utc::now(),
            ended_at: None,
            stt_backend: stt,
            tts_backend: tts,
            llm_backend: llm,
            vad_backend: vad,
            transcript: Vec::new(),
            latencies: Vec::new(),
            agent: String::new(),
            agent_name: String::new(),
            flow: None,
            channel: String::new(),
            direction: String::new(),
            peer: None,
            requested_by: None,
            seen: vesper::Snapshot::default(),
            hearing_from: None,
            state: Default::default(),
        }
    }

    pub fn push(&mut self, speaker: Speaker, text: String) {
        self.transcript.push(TranscriptEntry::new(speaker, text));
    }

    /// The reply being delivered: the last line that is not a floating aside,
    /// if it is the assistant's (a filler is a line of its own, never a reply).
    fn reply(&mut self) -> Option<&mut TranscriptEntry> {
        self.transcript.iter_mut().rev().find(|e| !e.floating).filter(|e| matches!(e.speaker, Speaker::Assistant) && !e.filler)
    }

    /// Append one transcribed speech segment (`t_ms` into the call): segments
    /// of one turn (split at pauses) read as one line.
    pub fn push_user_segment(&mut self, text: &str, t_ms: u64) {
        let from = self.hearing_from.take().unwrap_or(t_ms);
        match self.transcript.last_mut() {
            Some(last) if matches!(last.speaker, Speaker::User) && !last.aside => {
                last.text.push(' ');
                last.text.push_str(text.trim());
                last.to_ms = Some(t_ms);
            }
            _ => self.transcript.push(TranscriptEntry { from_ms: Some(from), to_ms: Some(t_ms), ..TranscriptEntry::new(Speaker::User, text.trim().to_string()) }),
        }
    }

    /// The user barged in: mark the reply in progress (if any) as cut off.
    pub fn mark_interrupted(&mut self) {
        if let Some(last) = self.reply() {
            last.interrupted = true;
        }
    }

    /// The user said `said` over the reply, which went on, at `t_ms` into the
    /// call: the reply splits after the words heard by then (`heard`) — or,
    /// not exactly known (`None`), the aside floats after the reply.
    pub fn aside(&mut self, said: &str, heard: Option<&str>, t_ms: u64) {
        let entry = TranscriptEntry { aside: true, from_ms: Some(t_ms), to_ms: Some(t_ms), ..TranscriptEntry::new(Speaker::User, said.to_string()) };
        let Some(heard) = heard else {
            self.transcript.push(TranscriptEntry { floating: true, ..entry });
            return;
        };
        let at = self.transcript.len();
        // `heard` counts from the reply's start: the reply's earlier pieces (split
        // off by earlier asides) are behind the last one.
        let start = self.transcript.iter().rposition(|e| matches!(e.speaker, Speaker::User) && !e.aside).map_or(0, |i| i + 1);
        let before: usize = self.transcript[start..at.saturating_sub(1)].iter().filter(|e| matches!(e.speaker, Speaker::Assistant)).map(|e| e.text.split_whitespace().count()).sum();
        let n = heard.split_whitespace().count().saturating_sub(before);
        if let Some(last) = self.transcript.last_mut().filter(|e| matches!(e.speaker, Speaker::Assistant)) {
            let words: Vec<&str> = last.text.split_whitespace().collect();
            if n == 0 {
                // Before any of this piece was heard: the aside comes first.
                self.transcript.insert(at - 1, entry);
                return;
            }
            if n <= words.len() {
                let rest = words[n..].join(" ");
                last.text = words[..n].join(" ");
                let was_to = last.to_ms.take();
                if last.from_ms.is_some() {
                    last.to_ms = Some(t_ms);
                }
                self.transcript.push(entry);
                if !rest.is_empty() {
                    self.transcript.push(TranscriptEntry { from_ms: Some(t_ms), to_ms: was_to, ..TranscriptEntry::new(Speaker::Assistant, rest) });
                }
                return;
            }
        }
        self.transcript.push(entry);
    }

    /// Append one assistant sentence to the current reply. The LLM is streamed
    /// as separate sentences, but a single reply should read as one line — so we
    /// append to the last entry when it is already the assistant's (same reply),
    /// and only start a new line when the previous speaker was the user (a fresh
    /// turn). Keeps the transcript from fragmenting one answer across many lines.
    pub fn push_assistant_sentence(&mut self, sentence: &str) {
        let sentence = sentence.trim();
        if sentence.is_empty() {
            return;
        }
        match self.reply() {
            Some(last) => {
                if !last.text.is_empty() {
                    last.text.push(' ');
                }
                last.text.push_str(sentence);
            }
            None => self.push(Speaker::Assistant, sentence.to_string()),
        }
    }

    /// Fold one session event into the transcript (the daemon to save it,
    /// the TUI to show it).
    pub fn apply(&mut self, ev: &SessionEvent) {
        let t_ms = (Utc::now() - self.started_at).num_milliseconds().max(0);
        // A turn's latency is complete at its first reply audio.
        let answered = self.seen.latency.response.is_some();
        self.seen.apply(t_ms as u64, ev);
        if !answered && self.seen.latency.response.is_some() {
            self.latencies.push(self.seen.latency.clone());
        }
        let t_ms = t_ms as u64;
        match ev {
            SessionEvent::StateVariableSet { name, value } => {
                self.state.insert(name.clone(), value.clone());
            }
            SessionEvent::StateVariableCleared { name, .. } => {
                self.state.remove(name);
            }
            // When each line was heard, for the recording's timeline.
            SessionEvent::State(Phase::HearingUser) => {
                self.hearing_from.get_or_insert(t_ms);
            }
            SessionEvent::State(Phase::Speaking) => {
                self.hearing_from = None; // a sound that was no line of its own
                if let Some(r) = self.reply().filter(|r| r.from_ms.is_none()) {
                    r.from_ms = Some(t_ms);
                }
            }
            SessionEvent::State(Phase::Listening) => {
                if let Some(r) = self.reply().filter(|r| r.from_ms.is_some() && r.to_ms.is_none()) {
                    r.to_ms = Some(t_ms);
                }
            }
            SessionEvent::UserTranscript(t) => self.push_user_segment(t, t_ms),
            SessionEvent::AssistantSentence(s) => {
                self.push_assistant_sentence(s);
                // Started over audio already playing: no Speaking event will time it.
                if !matches!(self.seen.phase, Phase::Thinking) {
                    if let Some(r) = self.reply().filter(|r| r.from_ms.is_none()) {
                        r.from_ms = Some(t_ms);
                    }
                }
            }
            SessionEvent::BargeIn => {
                if let Some(r) = self.reply().filter(|r| r.from_ms.is_some() && r.to_ms.is_none()) {
                    r.to_ms = Some(t_ms);
                }
                self.mark_interrupted();
            }
            SessionEvent::Aside { said, heard, ago_ms } => {
                self.hearing_from = None;
                self.aside(said, heard.as_deref(), t_ms.saturating_sub(*ago_ms));
            }
            // The external agent's moves read as lines of their own.
            SessionEvent::InsertStarted { kind, text } => self.push(Speaker::Agent, match kind {
                InsertKind::Event => format!("event · {text}"),
                InsertKind::Speech => "inserted speech".into(),
                InsertKind::Sound => "inserted sound".into(),
            }),
            SessionEvent::AgentInterrupt => self.push(Speaker::Agent, "interrupt".into()),
            SessionEvent::PhraseSaid { text } => {
                self.transcript.push(TranscriptEntry { filler: true, from_ms: Some(t_ms), to_ms: Some(t_ms), ..TranscriptEntry::new(Speaker::Assistant, text.clone()) });
            }
            _ => {}
        }
    }

    /// The session state after the events applied so far.
    pub fn snapshot(&self) -> &vesper::Snapshot {
        &self.seen
    }

    pub fn duration_secs(&self) -> i64 {
        let end = self.ended_at.unwrap_or_else(Utc::now);
        (end - self.started_at).num_seconds()
    }

    /// Compact summary line for list views.
    pub fn summary(&self) -> String {
        let when = self.started_at.format("%Y-%m-%d %H:%M");
        let dur = self.duration_secs();
        let preview: String = self
            .transcript
            .iter()
            .find(|e| matches!(e.speaker, Speaker::User))
            .map(|e| {
                let t = e.text.replace('\n', " ");
                if t.chars().count() > 60 { t.chars().take(60).collect::<String>() + "…" } else { t }
            })
            .unwrap_or_else(|| "(no transcript)".into());
        format!("{when} · {dur:>3}s · {preview}")
    }
}

#[derive(Clone)]
pub struct HistoryStore {
    root: PathBuf,
}

impl HistoryStore {
    /// `history/` next to vesperd's socket: `<data dir>/vesper/history`, or
    /// beside `$VESPER_SOCKET` (so each vesperd can have its own folder).
    pub fn open_default() -> anyhow::Result<Self> {
        let root = crate::local::socket_path().parent().context("no data dir")?.join("history");
        fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Self { root })
    }

    pub fn save(&self, record: &CallRecord) -> anyhow::Result<()> {
        let path = self.root.join(format!("{}.json", record.id));
        let bytes = serde_json::to_vec_pretty(record).context("serialising call record")?;
        fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    pub fn list(&self) -> anyhow::Result<Vec<CallRecord>> {
        let mut out = Vec::new();
        let read = match fs::read_dir(&self.root) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for entry in read {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") { continue; }
            let Ok(bytes) = fs::read(&path) else { continue };
            if let Ok(rec) = serde_json::from_slice::<CallRecord>(&bytes) {
                out.push(rec);
            }
        }
        out.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        Ok(out)
    }

    /// Call `id`'s record, if it was saved.
    pub fn get(&self, id: Uuid) -> Option<CallRecord> {
        serde_json::from_slice(&fs::read(self.root.join(format!("{id}.json"))).ok()?).ok()
    }

    pub fn delete(&self, id: Uuid) -> anyhow::Result<()> {
        let path = self.root.join(format!("{id}.json"));
        if path.exists() { fs::remove_file(&path)?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper::{GatePath, Phase};

    #[test]
    fn an_aside_splits_the_reply_where_it_was_said() {
        let mut rec = CallRecord::new("stt".into(), "tts".into(), "llm".into(), "vad".into());
        rec.apply(&SessionEvent::UserTranscript("tell me about cats".into()));
        rec.apply(&SessionEvent::AssistantSentence("Cats are small carnivores.".into()));
        rec.apply(&SessionEvent::AssistantSentence("They sleep a lot.".into()));
        rec.apply(&SessionEvent::Aside { said: "Okay.".into(), heard: Some("Cats are small".into()), ago_ms: 0 });
        rec.apply(&SessionEvent::Aside { said: "Haan.".into(), heard: Some("Cats are small carnivores. They sleep".into()), ago_ms: 0 });
        rec.apply(&SessionEvent::AssistantSentence("And purr.".into()));
        let lines: Vec<(&str, &str)> = rec.transcript.iter().map(|e| (match e.speaker { Speaker::User => "user", _ => "vesper" }, e.text.as_str())).collect();
        assert_eq!(lines, [("user", "tell me about cats"), ("vesper", "Cats are small"), ("user", "Okay."), ("vesper", "carnivores. They sleep"), ("user", "Haan."), ("vesper", "a lot. And purr.")]);
    }

    #[test]
    fn an_aside_without_an_exact_place_floats_after_the_reply_with_its_time() {
        let mut rec = CallRecord::new("stt".into(), "tts".into(), "llm".into(), "vad".into());
        rec.apply(&SessionEvent::UserTranscript("tell me about cats".into()));
        rec.apply(&SessionEvent::AssistantSentence("Cats are small carnivores.".into()));
        rec.apply(&SessionEvent::State(Phase::Speaking));
        rec.apply(&SessionEvent::Aside { said: "Okay.".into(), heard: None, ago_ms: 0 });
        rec.apply(&SessionEvent::AssistantSentence("They sleep a lot.".into()));
        rec.apply(&SessionEvent::State(Phase::Listening));
        let lines: Vec<(&str, bool)> = rec.transcript.iter().map(|e| (e.text.as_str(), e.floating)).collect();
        assert_eq!(lines, [("tell me about cats", false), ("Cats are small carnivores. They sleep a lot.", false), ("Okay.", true)], "the reply stays whole");
        let reply = &rec.transcript[1];
        assert!(reply.from_ms.is_some() && reply.to_ms.is_some(), "the reply knows when it was heard");
        assert!(rec.transcript[2].from_ms.is_some(), "the aside knows when it was said");
    }

    #[test]
    fn a_call_keeps_each_turns_latency() {
        let mut rec = CallRecord::new("stt".into(), "tts".into(), "llm".into(), "vad".into());
        let queued = || SessionEvent::PlaybackQueued { bytes: 2, total_so_far: 2, level: 0.1 };
        for _ in 0..2 {
            for ev in [
                SessionEvent::VadFrame { is_speech: true, other: false, rms: 0.2, audio_ms: 0 },
                SessionEvent::VadFrame { is_speech: false, other: false, rms: 0.0, audio_ms: 0 },
                SessionEvent::UserTranscript("hello".into()),
                SessionEvent::GateFired { path: GatePath::Fast },
                SessionEvent::State(Phase::Speaking),
                queued(),
                queued(),
            ] {
                rec.apply(&ev);
            }
        }
        assert_eq!(rec.latencies.len(), 2, "one latency per answered turn");
        assert!(rec.latencies.iter().all(|l| l.response.is_some() && l.first_audio.is_some()));
        assert_eq!(rec.snapshot().counters.turns, 2);
        let back: CallRecord = serde_json::from_str(&serde_json::to_string(&rec).unwrap()).unwrap();
        assert_eq!(back.latencies.len(), 2);
    }

    /// A reply streamed as several sentences must collapse into ONE assistant
    /// line, and a new user turn must start a fresh assistant line next time.
    #[test]
    fn assistant_sentences_concatenate_per_reply() {
        let mut rec = CallRecord::new("s".into(), "t".into(), "l".into(), "v".into());

        rec.push(Speaker::User, "hello".into());
        rec.push_assistant_sentence("Hi there!");
        rec.push_assistant_sentence("How can I help you today?");

        rec.push(Speaker::User, "what's the time".into());
        rec.push_assistant_sentence("It is noon.");
        rec.push_assistant_sentence("");          // ignored
        rec.push_assistant_sentence("   ");       // ignored

        let lines: Vec<(&Speaker, &str)> = rec
            .transcript
            .iter()
            .map(|e| (&e.speaker, e.text.as_str()))
            .collect();

        assert_eq!(lines.len(), 4, "expected 4 lines, got {lines:?}");
        assert!(matches!(lines[0].0, Speaker::User));
        assert_eq!(lines[1].1, "Hi there! How can I help you today?");
        assert!(matches!(lines[2].0, Speaker::User));
        assert_eq!(lines[3].1, "It is noon.");
    }
}
