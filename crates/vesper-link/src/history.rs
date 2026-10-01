//! Call-history persistence. Each call is one JSON file under
//! `$XDG_DATA_HOME/vesper/history/<id>.json` (or the platform
//! equivalent via the `dirs` crate).

use std::fs;
use std::path::PathBuf;

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper::{InsertKind, SessionEvent};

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
        }
    }

    pub fn push(&mut self, speaker: Speaker, text: String) {
        self.transcript.push(TranscriptEntry { at: Utc::now(), speaker, text, interrupted: false });
    }

    /// Append one transcribed speech segment: segments of one turn (split at
    /// pauses) read as one line.
    pub fn push_user_segment(&mut self, text: &str) {
        match self.transcript.last_mut() {
            Some(last) if matches!(last.speaker, Speaker::User) => {
                last.text.push(' ');
                last.text.push_str(text.trim());
            }
            _ => self.push(Speaker::User, text.trim().to_string()),
        }
    }

    /// The user barged in: mark the reply in progress (if any) as cut off.
    pub fn mark_interrupted(&mut self) {
        if let Some(last) = self.transcript.last_mut().filter(|e| matches!(e.speaker, Speaker::Assistant)) {
            last.interrupted = true;
        }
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
        match self.transcript.last_mut() {
            Some(last) if matches!(last.speaker, Speaker::Assistant) => {
                if !last.text.is_empty() {
                    last.text.push(' ');
                }
                last.text.push_str(sentence);
            }
            _ => self.push(Speaker::Assistant, sentence.to_string()),
        }
    }

    /// Fold one session event into the transcript (the daemon to save it,
    /// the TUI to show it).
    pub fn apply(&mut self, ev: &SessionEvent) {
        match ev {
            SessionEvent::UserTranscript(t) => self.push_user_segment(t),
            SessionEvent::AssistantSentence(s) => self.push_assistant_sentence(s),
            SessionEvent::BargeIn => self.mark_interrupted(),
            // The external agent's moves read as lines of their own.
            SessionEvent::InsertStarted { kind, text } => self.push(Speaker::Agent, match kind {
                InsertKind::Event => format!("event · {text}"),
                InsertKind::Speech => "inserted speech".into(),
                InsertKind::Sound => "inserted sound".into(),
            }),
            SessionEvent::AgentInterrupt => self.push(Speaker::Agent, "interrupt".into()),
            _ => {}
        }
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
    pub fn open_default() -> anyhow::Result<Self> {
        let root = dirs::data_dir()
            .or_else(dirs::home_dir)
            .context("no data/home dir")?
            .join("vesper")
            .join("history");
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

    pub fn delete(&self, id: Uuid) -> anyhow::Result<()> {
        let path = self.root.join(format!("{id}.json"));
        if path.exists() { fs::remove_file(&path)?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
