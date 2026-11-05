//! # `context::engine` — the per-session context engine
//!
//! One async actor per session owns the conversation state and builds every
//! prompt:
//!
//! - **commit** a settled turn (what the user said, what they actually *heard*
//!   of the reply, and the unspoken remainder if they interrupted);
//! - **compose** the [`ChatPrompt`] for the next reply: each
//!   [`ContextSource`] contributes its system section, then the recent turns
//!   and the current utterance are fitted to the token budget;
//! - **history** — the same prompt without a current turn, for the turn judge.
//!
//! ```text
//!                 ┌──────────── ContextEngine ────────────┐
//! commit(turn) ──►│ working set · rolling summary · recall │──► summarizer (background)
//!                 │ sources: charter ▸ system prompt ▸ …   │
//! compose(user) ◄─┤ assemble under compose_budget_tokens   │
//!                 └────────────────────────────────────────┘
//! ```
//!
//! Head-only compaction: when the working set exceeds `working_set_max_turns`,
//! the oldest `head_compact_turns` are summarised **in a background task** so
//! compose never waits on an LLM. The watermark only advances when the summary
//! succeeds, so a failed summarisation loses nothing — it is retried after the
//! next committed turn.

use std::collections::VecDeque;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::context::{
    assemble::{assemble, AssembleInput},
    config::ContextConfig,
    recall::Recall,
    source::{self, ContextSource, ContextView},
    summary::{LlmSummarizer, Summarizer},
};
use crate::error::VesperResult;
use crate::traits::{ChatMessage, ChatPrompt, ThinkingEngine};

/// One settled conversation turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnRecord {
    /// The user's full query (an external event's text; empty for speech an
    /// external agent inserted).
    pub user: String,
    /// The part of the reply the user actually heard.
    pub assistant: String,
    /// The part of the reply that was generated but never heard.
    pub unspoken: String,
    /// The user barged in before the reply finished.
    pub interrupted: bool,
}

/// Told the conversation-so-far prompt (no current turn) when it changes.
pub type ChangeHook = Arc<dyn Fn(ChatPrompt) + Send + Sync>;

enum Msg {
    Commit(TurnRecord),
    /// Where compaction is reported (the session's events).
    Attach(crate::events::Events),
    /// Told the history prompt whenever it changes (and once now).
    OnChange(ChangeHook),
    /// `user: None` composes the history only (no current turn).
    Compose { user: Option<String>, reply: oneshot::Sender<ChatPrompt> },
}

struct Engine {
    cfg: ContextConfig,
    sources: Vec<Arc<dyn ContextSource>>,
    working: VecDeque<TurnRecord>,
    summary: String,
    recall: Recall,
    summarizer: Arc<dyn Summarizer>,
    /// In-flight compaction: resolves to (turns folded, summary result).
    compacting: Option<JoinHandle<(usize, anyhow::Result<String>)>>,
    events: Option<crate::events::Events>,
    on_change: Option<ChangeHook>,
}

fn render(t: &TurnRecord) -> Vec<String> {
    // A turn may be the assistant's alone (speech inserted by an external agent)…
    // …or the user's alone (words over an answer that went on).
    let user = (!t.user.is_empty()).then(|| format!("user: {}", t.user));
    let assistant = (!t.assistant.is_empty()).then(|| format!("assistant: {}", t.assistant));
    user.into_iter().chain(assistant).collect()
}

impl Engine {
    async fn compose(&self, user: Option<&str>) -> ChatPrompt {
        let view = ContextView {
            query: user.unwrap_or(""),
            turns: &self.working,
            summary: &self.summary,
            recall: &self.recall,
            config: &self.cfg,
        };
        let mut system = Vec::with_capacity(self.sources.len());
        for src in &self.sources {
            if let Some(section) = src.render(&view).await {
                system.push(section);
            }
        }
        let history: Vec<ChatMessage> = self
            .working
            .iter()
            .flat_map(|t| {
                let mut v = Vec::with_capacity(2);
                if !t.user.is_empty() {
                    v.push(ChatMessage::user(t.user.clone()));
                }
                if !t.assistant.is_empty() {
                    v.push(ChatMessage::assistant(t.assistant.clone()));
                }
                v
            })
            .collect();
        let prompt = assemble(&AssembleInput { system: &system, history: &history, current_user: user, budget_tokens: self.cfg.compose_budget_tokens });
        tracing::trace!(target: "context", "🧾 system block\n{}", prompt.system);
        if tracing::enabled!(target: "context", tracing::Level::DEBUG) {
            let kept = prompt.messages.len().saturating_sub(usize::from(user.is_some()));
            debug!(target: "context", turns = self.working.len(), messages_kept = kept, system_chars = prompt.system.len(), "🧾 composed\n{}", prompt.messages.iter().map(|m| format!("  {:?}: {}", m.role, m.content)).collect::<Vec<_>>().join("\n"));
        }
        prompt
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
        self.compacting = Some(tokio::spawn(async move { (n, summarizer.summarize(&batch).await) }));
        self.emit(crate::events::SessionEvent::CompactionStarted { turns: n });
    }

    /// The history prompt changed: tell the hook (it warms the LLM's prompt
    /// cache for the next request).
    async fn changed(&self) {
        if let Some(hook) = &self.on_change {
            hook(self.compose(None).await);
        }
    }

    fn emit(&self, ev: crate::events::SessionEvent) {
        if let Some(events) = &self.events {
            events.emit(ev);
        }
    }

    fn compacted(&mut self, n: usize, result: anyhow::Result<String>) {
        self.emit(crate::events::SessionEvent::CompactionDone { turns: n, ok: result.is_ok() });
        match result {
            Ok(summary) => {
                for t in self.working.drain(..n) {
                    for line in render(&t) {
                        self.recall.put(line);
                    }
                }
                self.summary = summary;
                debug!(target: "context", folded = n, "📚 head compacted into rolling summary");
            }
            Err(e) => warn!(target: "context", "compaction failed (will retry next turn): {e:#}"),
        }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Msg>) {
        info!(target: "context", "🧠 context engine online");
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(Msg::Commit(turn)) => {
                        self.working.push_back(turn);
                        self.maybe_compact();
                        self.changed().await; // the old context until compaction is done
                    }
                    Some(Msg::Attach(events)) => self.events = Some(events),
                    Some(Msg::OnChange(hook)) => {
                        self.on_change = Some(hook);
                        self.changed().await;
                    }
                    Some(Msg::Compose { user, reply }) => {
                        let _ = reply.send(self.compose(user.as_deref()).await);
                    }
                    None => break,
                },
                done = async { self.compacting.as_mut().unwrap().await }, if self.compacting.is_some() => {
                    self.compacting = None;
                    match done {
                        Ok((n, r)) => {
                            let ok = r.is_ok();
                            self.compacted(n, r);
                            if ok {
                                self.changed().await; // the compacted context, warmed while the reply may still be playing
                            }
                        }
                        Err(e) => warn!(target: "context", "summarizer task failed: {e}"),
                    }
                }
            }
        }
        if let Some(h) = self.compacting.take() {
            h.abort();
        }
        info!(target: "context", "💤 context engine stopped");
    }
}

/// Cheap cloneable handle to the session's context engine. The actor stops
/// when the last handle is dropped.
#[derive(Clone, Debug)]
pub struct ContextEngine {
    tx: mpsc::Sender<Msg>,
    conversation: Option<Arc<crate::conversation::Conversation>>,
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Msg::Commit(_) => "Commit",
            Msg::Attach(_) => "Attach",
            Msg::OnChange(_) => "OnChange",
            Msg::Compose { .. } => "Compose",
        })
    }
}

impl ContextEngine {
    /// Validate `cfg` and spawn with the built-in sources and an LLM summarizer
    /// (pass the conversation engine to reuse it, or a dedicated one). Needs a
    /// Tokio runtime.
    pub fn spawn(cfg: ContextConfig, summarizer: Arc<dyn ThinkingEngine>) -> VesperResult<Self> {
        let target = cfg.summary_target_chars;
        Self::spawn_with(cfg, Arc::new(LlmSummarizer::new(summarizer, target)), Vec::new())
    }

    /// Validate `cfg` and spawn with any [`Summarizer`] and your own sources,
    /// which are placed after the session instruction.
    pub fn spawn_with(
        cfg: ContextConfig,
        summarizer: Arc<dyn Summarizer>,
        extra_sources: Vec<Arc<dyn ContextSource>>,
    ) -> VesperResult<Self> {
        cfg.validate()?;
        let mut sources: Vec<Arc<dyn ContextSource>> = vec![
            Arc::new(source::Charter::default()),
            Arc::new(source::SystemPrompt),
            Arc::new(source::SessionInstruction),
            Arc::new(source::ConversationState),
        ];
        sources.extend(extra_sources);
        sources.extend([
            Arc::new(source::RollingSummary) as Arc<dyn ContextSource>,
            Arc::new(source::RecalledExcerpts),
            Arc::new(source::InterruptionNote),
        ]);
        let (tx, rx) = mpsc::channel(cfg.channel_capacity);
        let conversation = cfg.conversation.clone();
        let actor = Engine {
            sources,
            cfg,
            working: VecDeque::new(),
            summary: String::new(),
            recall: Recall::default(),
            summarizer,
            compacting: None,
            events: None,
            on_change: None,
        };
        tokio::spawn(actor.run(rx));
        Ok(Self { tx, conversation })
    }

    /// The call's conversation state, if it has one.
    pub fn conversation(&self) -> Option<Arc<crate::conversation::Conversation>> {
        self.conversation.clone()
    }

    /// Report compaction to `events` (a session's), from now on.
    pub fn attach(&self, events: crate::events::Events) {
        if self.tx.try_send(Msg::Attach(events)).is_err() {
            warn!(target: "context", "attach dropped — actor is busy or gone");
        }
    }

    /// Call `hook` with the history prompt now and whenever it changes (a
    /// turn settled, a compaction done).
    pub fn on_change(&self, hook: ChangeHook) {
        if self.tx.try_send(Msg::OnChange(hook)).is_err() {
            warn!(target: "context", "on_change dropped — actor is busy or gone");
        }
    }

    /// Record a settled turn.
    pub async fn commit(&self, turn: TurnRecord) {
        if self.tx.send(Msg::Commit(turn)).await.is_err() {
            warn!(target: "context", "commit dropped — actor is gone");
        }
    }

    /// The prompt answering `user`. Falls back to a bare single-turn prompt if
    /// the actor is gone, so a reply is still possible.
    pub async fn compose(&self, user: &str) -> ChatPrompt {
        self.request(Some(user.to_string())).await.unwrap_or_else(|| ChatPrompt::single("", user))
    }

    /// The conversation so far (system block + settled turns), without a
    /// current turn — what the turn judge reads.
    pub async fn history(&self) -> ChatPrompt {
        self.request(None).await.unwrap_or_default()
    }

    async fn request(&self, user: Option<String>) -> Option<ChatPrompt> {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Msg::Compose { user, reply }).await.is_err() {
            warn!(target: "context", "compose failed — actor is gone");
            return None;
        }
        rx.await.ok()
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
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    #[tokio::test]
    async fn system_prompt_history_and_current_turn_are_composed() {
        let cfg = ContextConfig { system_instruction: "Speak like a pirate.".into(), ..Default::default() };
        let h = ContextEngine::spawn_with(cfg, Arc::new(Concat), Vec::new()).unwrap();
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
        let h = ContextEngine::spawn_with(ContextConfig::default(), Arc::new(Concat), Vec::new()).unwrap();
        h.commit(TurnRecord { user: "tell me".into(), assistant: "Once upon".into(), unspoken: "a time there was".into(), interrupted: true }).await;
        let p = h.compose("stop").await;
        assert_eq!(p.messages[1], ChatMessage::assistant("Once upon"));
        assert!(p.system.contains("a time there was"));
    }

    #[tokio::test]
    async fn head_compaction_folds_into_summary_and_recall() {
        let cfg = ContextConfig { working_set_max_turns: 4, head_compact_turns: 2, ..Default::default() };
        let h = ContextEngine::spawn_with(cfg, Arc::new(Concat), Vec::new()).unwrap();
        let (events, mut rx) = crate::events::Events::channel(16);
        h.attach(events);
        let changes: Arc<std::sync::Mutex<Vec<usize>>> = Arc::default();
        let log = changes.clone();
        h.on_change(Arc::new(move |p: ChatPrompt| log.lock().unwrap().push(p.messages.len())));
        for i in 0..5 {
            h.commit(turn(i)).await;
        }
        settle().await;
        let p = h.compose("question 0 again").await;
        let mut seen = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            seen.push(format!("{ev:?}"));
        }
        assert_eq!(seen, ["CompactionStarted { turns: 2 }", "CompactionDone { turns: 2, ok: true }"], "compaction reported");
        // Told at the start, after each turn (the old context while compaction
        // runs), and once more with the compacted context.
        assert_eq!(*changes.lock().unwrap(), [0, 2, 4, 6, 8, 10, 6], "history prompt sizes as it changed");
        assert!(p.system.contains("[4 lines]"), "summary missing: {}", p.system);
        assert!(p.system.contains("question 0"), "recall missing");
        assert!(!p.messages.iter().any(|m| m.content == "answer 0"), "compacted turn still verbatim");
    }

    struct Weather;
    #[async_trait]
    impl ContextSource for Weather {
        fn name(&self) -> &str {
            "weather"
        }
        async fn render(&self, v: &ContextView<'_>) -> Option<String> {
            v.query.contains("umbrella").then(|| "It is raining in Pune.".to_string())
        }
    }

    #[tokio::test]
    async fn custom_sources_contribute_and_history_has_no_current_turn() {
        let h = ContextEngine::spawn_with(ContextConfig::default(), Arc::new(Concat), vec![Arc::new(Weather)]).unwrap();
        h.commit(turn(1)).await;
        assert!(h.compose("do I need an umbrella?").await.system.contains("raining in Pune"));
        assert!(!h.compose("hello").await.system.contains("raining"));
        let hist = h.history().await;
        assert_eq!(hist.messages.last(), Some(&ChatMessage::assistant("answer 1")));
        assert!(hist.system.contains("VESPER"));
    }

    #[tokio::test]
    async fn failed_compaction_loses_nothing() {
        let cfg = ContextConfig { working_set_max_turns: 2, head_compact_turns: 1, ..Default::default() };
        let h = ContextEngine::spawn_with(cfg, Arc::new(Failing), Vec::new()).unwrap();
        for i in 0..3 {
            h.commit(turn(i)).await;
        }
        settle().await;
        let p = h.compose("x").await;
        assert!(p.messages.iter().any(|m| m.content == "answer 0"));
    }
}
