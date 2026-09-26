//! # `memory::engram` — the per-session context actor
//!
//! **ENGRAM — Encoded Narrative & Grounded Recall Augmentation Module.** One
//! async actor per session owns the conversation and answers two requests:
//!
//! - **commit** a settled turn (what the user said, what they actually *heard*
//!   of the reply, and the unspoken remainder if they interrupted);
//! - **compose** the [`ChatPrompt`] for the next reply.
//!
//! ```text
//! Oracle ──commit(TurnRecord)──►  Engram  ◄──compose(user)── Oracle
//!                                  │  working set (verbatim, recent)
//!                                  │  rolling summary (older head)
//!                                  │  recall (compacted turns, searchable)
//!                                  └─► summarizer task (off the actor loop)
//! ```
//!
//! Head-only compaction: when the working set exceeds `working_set_max_turns`,
//! the oldest `head_compact_turns` are summarised **in a background task** so
//! compose never waits on an LLM. The watermark only advances when the summary
//! succeeds, so a failed summarisation loses nothing — it is retried after the
//! next committed turn.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::memory::{
    compose::{compose, ComposeInput},
    config::EngramConfig,
    directive::{Constitution, TALKING_DIRECTIVE},
    recall::Recall,
    summary::{LlmSummarizer, Summarizer},
};
use crate::error::VesperResult;
use crate::traits::{ChatMessage, ChatPrompt, ThinkingEngine};

/// One settled conversation turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnRecord {
    /// The user's full query.
    pub user: String,
    /// The part of the reply the user actually heard.
    pub assistant: String,
    /// The part of the reply that was generated but never heard.
    pub unspoken: String,
    /// The user barged in before the reply finished.
    pub interrupted: bool,
}

enum Msg {
    Commit(TurnRecord),
    Compose { user: String, reply: oneshot::Sender<ChatPrompt> },
}

struct Engram {
    cfg: EngramConfig,
    charter: String,
    working: VecDeque<TurnRecord>,
    summary: String,
    recall: Recall,
    summarizer: Arc<dyn Summarizer>,
    /// In-flight compaction: resolves to (turns folded, summary result).
    compacting: Option<JoinHandle<(usize, anyhow::Result<String>)>>,
}

fn render(t: &TurnRecord) -> [String; 2] {
    [format!("user: {}", t.user), format!("assistant: {}", t.assistant)]
}

impl Engram {
    fn compose(&self, user: &str) -> ChatPrompt {
        let recalled = self.recall.search(user, self.cfg.recall_top_k);
        let recalled = if recalled.is_empty() {
            String::new()
        } else {
            format!("Relevant earlier conversation:\n{}", recalled.join("\n"))
        };
        let summary = if self.summary.is_empty() {
            String::new()
        } else {
            format!("Summary of the earlier conversation: {}", self.summary)
        };
        let note = match self.working.back() {
            Some(t) if t.interrupted => format!(
                "The user interrupted your previous reply. They heard only: \"{}\". \
                 You had planned to continue: \"{}\". Do not repeat what they heard; \
                 respond to what they say now.",
                t.assistant, t.unspoken
            ),
            _ => String::new(),
        };
        let system = [
            self.charter.as_str(),
            TALKING_DIRECTIVE,
            &self.cfg.system_instruction,
            &self.cfg.session_instruction,
            &summary,
            &recalled,
            &note,
        ];
        let history: Vec<ChatMessage> = self
            .working
            .iter()
            .flat_map(|t| {
                let mut v = vec![ChatMessage::user(t.user.clone())];
                if !t.assistant.is_empty() {
                    v.push(ChatMessage::assistant(t.assistant.clone()));
                }
                v
            })
            .collect();
        compose(&ComposeInput { system: &system, history: &history, current_user: user, budget_tokens: self.cfg.compose_budget_tokens })
    }

    fn maybe_compact(&mut self) {
        if self.compacting.is_some() || self.working.len() <= self.cfg.working_set_max_turns {
            return;
        }
        let n = self.cfg.head_compact_turns.min(self.working.len());
        let mut batch = Vec::with_capacity(n * 2 + 1);
        if !self.summary.is_empty() {
            batch.push(format!("Previous summary: {}", self.summary));
        }
        batch.extend(self.working.iter().take(n).flat_map(render));
        let summarizer = self.summarizer.clone();
        let timeout = Duration::from_millis(self.cfg.summary_timeout_ms);
        self.compacting = Some(tokio::spawn(async move {
            let r = crate::resilience::deadline(timeout, "summarizer", summarizer.summarize(&batch)).await;
            (n, r)
        }));
    }

    fn compacted(&mut self, n: usize, result: anyhow::Result<String>) {
        match result {
            Ok(summary) => {
                for t in self.working.drain(..n) {
                    for line in render(&t) {
                        self.recall.put(line);
                    }
                }
                self.summary = summary;
                debug!(target: "engram", folded = n, "📚 head compacted into rolling summary");
            }
            Err(e) => warn!(target: "engram", "compaction failed (will retry next turn): {e:#}"),
        }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Msg>) {
        info!(target: "engram", "🧠 Engram online");
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(Msg::Commit(turn)) => {
                        self.working.push_back(turn);
                        self.maybe_compact();
                    }
                    Some(Msg::Compose { user, reply }) => {
                        let _ = reply.send(self.compose(&user));
                    }
                    None => break,
                },
                done = async { self.compacting.as_mut().unwrap().await }, if self.compacting.is_some() => {
                    self.compacting = None;
                    match done {
                        Ok((n, r)) => self.compacted(n, r),
                        Err(e) => warn!(target: "engram", "summarizer task failed: {e}"),
                    }
                }
            }
        }
        if let Some(h) = self.compacting.take() {
            h.abort();
        }
        info!(target: "engram", "💤 Engram stopped");
    }
}

/// Cheap cloneable handle to the session's Engram actor. The actor stops when
/// the last handle is dropped.
#[derive(Clone, Debug)]
pub struct EngramHandle {
    tx: mpsc::Sender<Msg>,
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Msg::Commit(_) => "Commit",
            Msg::Compose { .. } => "Compose",
        })
    }
}

impl EngramHandle {
    /// Validate `cfg` and spawn with an LLM summarizer (pass the conversation
    /// engine to reuse it, or a dedicated summarizer engine). Needs a Tokio runtime.
    pub fn spawn(cfg: EngramConfig, summarizer: Arc<dyn ThinkingEngine>) -> VesperResult<Self> {
        let target = cfg.summary_target_chars;
        Self::spawn_with(cfg, Arc::new(LlmSummarizer::new(summarizer, target)))
    }

    /// Validate `cfg` and spawn with any [`Summarizer`].
    pub fn spawn_with(cfg: EngramConfig, summarizer: Arc<dyn Summarizer>) -> VesperResult<Self> {
        cfg.validate()?;
        let (tx, rx) = mpsc::channel(cfg.channel_capacity);
        let actor = Engram {
            charter: Constitution::default().render(),
            cfg,
            working: VecDeque::new(),
            summary: String::new(),
            recall: Recall::default(),
            summarizer,
            compacting: None,
        };
        tokio::spawn(actor.run(rx));
        Ok(Self { tx })
    }

    /// Record a settled turn.
    pub async fn commit(&self, turn: TurnRecord) {
        if self.tx.send(Msg::Commit(turn)).await.is_err() {
            warn!(target: "engram", "commit dropped — actor is gone");
        }
    }

    /// Compose the prompt answering `user`. Falls back to a bare single-turn
    /// prompt if the actor is gone, so a reply is still possible.
    pub async fn compose(&self, user: &str) -> ChatPrompt {
        let (reply, rx) = oneshot::channel();
        let sent = self.tx.send(Msg::Compose { user: user.to_string(), reply }).await;
        match (sent, rx.await) {
            (Ok(()), Ok(p)) => p,
            _ => {
                warn!(target: "engram", "compose failed — actor is gone");
                ChatPrompt::single("", user)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    struct Concat;
    #[async_trait]
    impl Summarizer for Concat {
        async fn summarize(&self, turns: &[String]) -> anyhow::Result<String> {
            Ok(format!("[{} lines]", turns.len()))
        }
    }

    struct Failing;
    #[async_trait]
    impl Summarizer for Failing {
        async fn summarize(&self, _: &[String]) -> anyhow::Result<String> {
            anyhow::bail!("down")
        }
    }

    fn turn(i: usize) -> TurnRecord {
        TurnRecord { user: format!("question {i}"), assistant: format!("answer {i}"), ..Default::default() }
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    #[tokio::test]
    async fn system_prompt_history_and_current_turn_are_composed() {
        let cfg = EngramConfig { system_instruction: "Speak like a pirate.".into(), ..Default::default() };
        let h = EngramHandle::spawn_with(cfg, Arc::new(Concat)).unwrap();
        h.commit(turn(1)).await;
        let p = h.compose("and now?").await;
        assert!(p.system.contains("VESPER"), "charter missing");
        assert!(p.system.contains("Speak like a pirate."), "system prompt dropped");
        assert_eq!(p.messages, vec![
            ChatMessage::user("question 1"),
            ChatMessage::assistant("answer 1"),
            ChatMessage::user("and now?"),
        ]);
    }

    #[tokio::test]
    async fn interrupted_turn_keeps_only_heard_text_and_notes_the_rest() {
        let h = EngramHandle::spawn_with(EngramConfig::default(), Arc::new(Concat)).unwrap();
        h.commit(TurnRecord { user: "tell me".into(), assistant: "Once upon".into(), unspoken: "a time there was".into(), interrupted: true }).await;
        let p = h.compose("stop").await;
        assert_eq!(p.messages[1], ChatMessage::assistant("Once upon"));
        assert!(p.system.contains("a time there was"));
    }

    #[tokio::test]
    async fn head_compaction_folds_into_summary_and_recall() {
        let cfg = EngramConfig { working_set_max_turns: 4, head_compact_turns: 2, ..Default::default() };
        let h = EngramHandle::spawn_with(cfg, Arc::new(Concat)).unwrap();
        for i in 0..5 {
            h.commit(turn(i)).await;
        }
        settle().await;
        let p = h.compose("question 0 again").await;
        assert!(p.system.contains("[4 lines]"), "summary missing: {}", p.system);
        assert!(p.system.contains("question 0"), "recall missing");
        assert!(!p.messages.iter().any(|m| m.content == "answer 0"), "compacted turn still verbatim");
    }

    #[tokio::test]
    async fn failed_compaction_loses_nothing() {
        let cfg = EngramConfig { working_set_max_turns: 2, head_compact_turns: 1, ..Default::default() };
        let h = EngramHandle::spawn_with(cfg, Arc::new(Failing)).unwrap();
        for i in 0..3 {
            h.commit(turn(i)).await;
        }
        settle().await;
        let p = h.compose("x").await;
        assert!(p.messages.iter().any(|m| m.content == "answer 0"));
    }
}
