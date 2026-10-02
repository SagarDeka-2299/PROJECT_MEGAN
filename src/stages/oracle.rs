//! # Stage 7 — `oracle` — the turn controller
//!
//! **ORACLE — Online Reasoning And Conversational Language Engine.** Python's
//! `thinking_loop`, grown into the one place that decides *what is delivered
//! next*: the reply to the user's turn, or an external agent's insert
//! ([`Director`](crate::session::Director)).
//!
//! Each delivery is a *turn*: a task that produces sentences (LLM or verbatim
//! text) or a sound, handed to the Chorus in order. A turn **settles** when
//!
//! - **completed** — produced, synthesised and played out;
//! - **interrupted** — the user (or the agent) barged in: every live turn is
//!   aborted (with a teardown deadline) and the context engine records only
//!   the **heard prefix** plus the unspoken rest. A user query nothing was
//!   heard of goes back into the slot so the user's continuation merges with
//!   it; an interrupted insert is dropped;
//! - **killed** — session shutdown.
//!
//! Scheduling, one producing turn at a time:
//!
//! - the user's query goes first;
//! - an **event** starts as soon as the current answer is *generated* (its
//!   reply queues behind the audio still playing);
//! - **speech** and **sound** start once everything is *delivered*;
//! - no insert starts while the user is speaking.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::audio::Clause;
use crate::context::{ContextEngine, SemanticCache, TurnRecord};
use crate::events::{CacheRoute, Phase, SessionEvent};
use crate::resilience::{Check, Llm};
use crate::session::{Insert, InsertKind};
use crate::control::PipeTx;
use crate::stages::ledger::Ledger;
use crate::stages::scribe::{QuerySlot, OnAir};
use crate::stages::{Ctx, Owned, Shared};
use crate::traits::ChatPrompt;

/// While an insert waits for the user to finish, re-check this often.
const USER_POLL: Duration = Duration::from_millis(50);

/// One delivery handed to the Chorus.
pub struct Turn {
    pub body: Body,
    pub ledger: Arc<Ledger>,
}

pub enum Body {
    /// Sentences to synthesise, in order, until the sender is dropped.
    Sentences(mpsc::Receiver<String>),
    /// Audio to play as-is (mono, `sample_rate` Hz).
    Sound { pcm: Vec<f32>, sample_rate: u32 },
    /// A short stand-alone phrase (a filler, nudge or repair): synthesised
    /// whole and brought up to speech loudness.
    Phrase(String),
}

impl Drop for Turn {
    /// However the Chorus lets go of a turn (done, interrupted, crashed),
    /// synthesis is over — so the Oracle can always settle.
    fn drop(&mut self) {
        self.ledger.synth_finished();
    }
}

pub struct OracleIo {
    pub brain: Arc<Notify>,
    pub slot: QuerySlot,
    pub turn_tx: PipeTx<Turn>,
    /// The external agent's inserts, in order.
    pub inserts: Shared<mpsc::Receiver<Insert>>,
    /// System 1's phrases (filler, nudge, repair) for the open user turn.
    pub phrases: Shared<mpsc::Receiver<String>>,
    /// What the user said over a paused answer that then went on (system 1:
    /// no new reply needed): kept for the history, after that answer.
    pub asides: Shared<mpsc::UnboundedReceiver<String>>,
    /// Answers prepared by an external brain, looked up by meaning.
    pub cache: Option<Arc<SemanticCache>>,
    /// System 1's verdict on a cached answer: as-is or as context.
    pub check: Arc<Check>,
    /// Where the answer being delivered is published (for a paused answer's verdict).
    pub on_air: OnAir,
}

/// What a live turn is delivering.
enum What {
    User(String),
    /// The event, as the user message the LLM answered.
    Event(String),
    Speech,
    Sound,
    /// A filler, nudge or repair: played as a turn (so the user can cut it
    /// like any speech), but never part of the conversation.
    Phrase,
}

impl What {
    fn insert_kind(&self) -> Option<InsertKind> {
        match self {
            What::User(_) | What::Phrase => None,
            What::Event(_) => Some(InsertKind::Event),
            What::Speech => Some(InsertKind::Speech),
            What::Sound => Some(InsertKind::Sound),
        }
    }
}

struct Live {
    what: What,
    epoch: u64,
    ledger: Arc<Ledger>,
    gen_err: Option<anyhow::Error>,
    /// The user's asides during this answer, committed right after it.
    asides: Vec<String>,
}

enum Step {
    Killed,
    Interrupted,
    Produced(Option<anyhow::Error>),
    PlayedOut,
    UserTurn,
    Inserted(Insert),
    InsertsClosed,
    Phrase(Option<String>),
    Aside(Option<String>),
    Recheck,
}

pub async fn oracle_loop(ctx: Ctx, io: OracleIo, llm: Arc<Llm>, context: ContextEngine) {
    let mut inserts = io.inserts.lock().await;
    let mut inserts_open = true;
    let mut phrases = io.phrases.lock().await;
    let mut phrases_open = true;
    let mut asides = io.asides.lock().await;
    let mut asides_open = true;
    // A phrase to say now (only while nothing else is live; the user's turn goes first).
    let mut phrase: Option<String> = None;
    let mut queue: VecDeque<Insert> = VecDeque::new();
    // Started turns, oldest first; only the newest can still be producing.
    let mut live: VecDeque<Live> = VecDeque::new();
    let mut producing: Option<Owned<anyhow::Result<()>>> = None;
    let mut user_ready = false;

    info!(target: "oracle", "🧠 Oracle online");
    loop {
        // ── Start the next delivery, if one may start now ────────────────
        let mut waiting_on_user = false;
        if producing.is_none() {
            let query = if std::mem::take(&mut user_ready) { io.slot.lock().unwrap_or_else(|p| p.into_inner()).take() } else { None };
            let say = phrase.take().filter(|_| live.is_empty());
            let next = match (query, say) {
                (Some(q), _) => Some(Next::User(q)),
                (None, Some(p)) => Some(Next::Phrase(p)),
                (None, None) => match queue.front() {
                    None => None,
                    Some(_) if user_speaking(&ctx, &io.slot) => {
                        waiting_on_user = true;
                        None
                    }
                    Some(Insert::Event(_)) if live.len() <= 1 => queue.pop_front().map(Next::Insert),
                    Some(Insert::Speech(_) | Insert::Sound { .. }) if live.is_empty() => queue.pop_front().map(Next::Insert),
                    Some(_) => None,
                },
            };
            if let Some(next) = next {
                match start(&ctx, &io, &llm, &context, &live, next).await {
                    Some((turn, task)) => {
                        live.push_back(turn);
                        producing = task;
                    }
                    None => break, // the Chorus is gone
                }
            }
        }

        // A phrase is not an answer to weigh: words over it are simply a new query.
        *io.on_air.lock().unwrap_or_else(|p| p.into_inner()) = live.front().filter(|l| !matches!(l.what, What::Phrase)).map(|l| l.ledger.clone());

        // ── Wait for something to happen ─────────────────────────────────
        let epoch = live.front().map(|l| l.epoch);
        let front_produced = live.len() > 1 || producing.is_none();
        let played_out = live.front().filter(|_| front_produced).and_then(|l| l.ledger.playback_end());
        let step = tokio::select! {
            biased;
            _ = ctx.halt.killed() => Step::Killed,
            _ = ctx.halt.interrupted(epoch.unwrap_or_default()), if epoch.is_some() => Step::Interrupted,
            r = async { (&mut producing.as_mut().expect("guarded").0).await }, if producing.is_some() => Step::Produced(match r {
                Ok(r) => r.err(),
                Err(e) => Some(anyhow::anyhow!("turn task failed: {e}")),
            }),
            // Held playback is not over: it may resume (the ledger then moves on).
            _ = sleep_until(played_out), if played_out.is_some() && !ctx.halt.is_held() => Step::PlayedOut,
            _ = ctx.halt.unheld(), if ctx.halt.is_held() => Step::Recheck,
            // A hold must re-arm the wait above: playback paused, so it is not over.
            _ = ctx.halt.held(), if !ctx.halt.is_held() => Step::Recheck,
            _ = async { live.front().expect("guarded").ledger.changed.notified().await }, if !live.is_empty() => Step::Recheck,
            _ = io.brain.notified() => Step::UserTurn,
            i = inserts.recv(), if inserts_open => i.map_or(Step::InsertsClosed, Step::Inserted),
            p = phrases.recv(), if phrases_open => Step::Phrase(p),
            a = asides.recv(), if asides_open => Step::Aside(a),
            _ = tokio::time::sleep(USER_POLL), if waiting_on_user => Step::Recheck,
        };

        match step {
            Step::Killed => break,
            Step::Interrupted => {
                if let Some(mut task) = producing.take() {
                    teardown(&ctx, &mut task).await;
                }
                // What was heard ends where playback was cut (held), not now.
                let cut = ctx.halt.cut().unwrap_or_else(Instant::now);
                for mut turn in live.drain(..) {
                    let (heard, unspoken) = turn.ledger.split_at(cut);
                    let said = std::mem::take(&mut turn.asides);
                    interrupted(&ctx, &io.slot, &context, turn, heard, unspoken).await;
                    commit_asides(&context, said).await;
                }
                if matches!(ctx.events.current_phase(), Phase::Thinking | Phase::Speaking) {
                    ctx.events.phase(Phase::Listening);
                }
            }
            Step::Produced(err) => {
                producing = None;
                if let Some(turn) = live.back_mut() {
                    turn.gen_err = err;
                }
            }
            Step::PlayedOut if ctx.halt.is_held() => {} // held as it ended: wait for the verdict
            Step::PlayedOut => {
                if let Some(mut turn) = live.pop_front() {
                    let (heard, unspoken) = turn.ledger.split_at(Instant::now());
                    let said = std::mem::take(&mut turn.asides);
                    completed(&ctx, &context, turn, heard, unspoken).await;
                    commit_asides(&context, said).await;
                }
                if live.is_empty() {
                    ctx.halt.end_turn();
                    ctx.events.phase(Phase::Listening);
                }
            }
            Step::UserTurn => user_ready = true,
            Step::Inserted(insert) => queue.push_back(insert),
            Step::InsertsClosed => inserts_open = false,
            // Stale if VESPER is already busy (a reply on its way or playing).
            Step::Phrase(Some(p)) => phrase = (live.is_empty() && producing.is_none()).then_some(p),
            Step::Phrase(None) => phrases_open = false,
            // It belongs after the answer it was said over (the one on air); with
            // none left, it goes in now.
            Step::Aside(Some(said)) => match live.iter_mut().find(|l| !matches!(l.what, What::Phrase)) {
                Some(turn) => turn.asides.push(said),
                None => commit_asides(&context, vec![said]).await,
            },
            Step::Aside(None) => asides_open = false,
            Step::Recheck => {}
        }
    }
    info!(target: "oracle", "🔇 Oracle stopped");
}

enum Next {
    User(String),
    Insert(Insert),
    Phrase(String),
}

/// The user is mid-utterance, or their finished turn is about to start.
fn user_speaking(ctx: &Ctx, slot: &QuerySlot) -> bool {
    ctx.events.current_phase() == Phase::HearingUser || slot.lock().unwrap_or_else(|p| p.into_inner()).is_some()
}

/// Begin delivering `next`: hand its turn to the Chorus and start producing it.
async fn start(
    ctx: &Ctx,
    io: &OracleIo,
    llm: &Arc<Llm>,
    context: &ContextEngine,
    live: &VecDeque<Live>,
    next: Next,
) -> Option<(Live, Option<Owned<anyhow::Result<()>>>)> {
    let epoch = ctx.halt.epoch();
    ctx.halt.begin_turn();
    if live.is_empty() && !matches!(next, Next::Phrase(_)) {
        ctx.events.phase(Phase::Thinking);
    }
    let ledger = Arc::new(Ledger::default());
    let (sentence_tx, sentences) = mpsc::channel(ctx.spec.text_queue_capacity);
    let llm_turn = |query: String, note: Option<String>, cache: Option<Arc<SemanticCache>>| {
        let brain = Brain { ctx: ctx.clone(), llm: llm.clone(), context: context.clone(), cache, check: io.check.clone() };
        Owned(tokio::spawn(think(brain, query, note, sentence_tx.clone(), ledger.clone())))
    };
    let (what, body, task) = match next {
        Next::User(query) => {
            info!(target: "oracle", %query, "💭 turn start");
            let task = llm_turn(query.clone(), None, io.cache.clone());
            (What::User(query), Body::Sentences(sentences), Some(task))
        }
        Next::Phrase(text) => {
            info!(target: "oracle", phrase = %text, "💬 phrase");
            (What::Phrase, Body::Phrase(text), None)
        }
        Next::Insert(insert) => {
            let kind = insert.kind();
            let (what, body, task, text) = match insert {
                Insert::Event(event) => {
                    let query = format!("[external event — not said by the user] {event}");
                    // Its reply follows audio still playing: tell the LLM what that says.
                    let playing: Vec<String> = live.iter().map(|l| l.ledger.full_text()).filter(|t| !t.is_empty()).collect();
                    let note = (!playing.is_empty())
                        .then(|| format!("You are still saying: \"{}\". Your reply follows it directly.", playing.join(" ")));
                    let task = llm_turn(query.clone(), note, None);
                    (What::Event(query), Body::Sentences(sentences), Some(task), event)
                }
                Insert::Speech(text) => {
                    let task = Owned(tokio::spawn(speak(ctx.clone(), text.clone(), sentence_tx.clone(), ledger.clone())));
                    (What::Speech, Body::Sentences(sentences), Some(task), text)
                }
                Insert::Sound { pcm, sample_rate } => (What::Sound, Body::Sound { pcm, sample_rate }, None, String::new()),
            };
            info!(target: "oracle", ?kind, "📥 insert start");
            ctx.events.emit(SessionEvent::InsertStarted { kind, text });
            (what, body, task)
        }
    };
    drop(sentence_tx); // the producing task holds the only sender
    io.turn_tx.send_in(epoch, Turn { body, ledger: ledger.clone() }).await.ok()?;
    Some((Live { what, epoch, ledger, gen_err: None, asides: Vec::new() }, task))
}

/// A live turn was cut off by a barge-in.
async fn interrupted(ctx: &Ctx, slot: &QuerySlot, context: &ContextEngine, turn: Live, heard: String, unspoken: String) {
    if let Some(kind) = turn.what.insert_kind() {
        ctx.events.emit(SessionEvent::InsertDropped { kind });
    }
    let user = match turn.what {
        What::User(query) if heard.is_empty() => {
            // False start: nothing reached the user — give the query back so
            // what they say next is merged with it into one turn.
            info!(target: "oracle", "↩️ interrupted before any audio — query restored");
            let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
            *slot = Some(match slot.take() {
                Some(newer) => format!("{query} {newer}"),
                None => query,
            });
            return;
        }
        What::User(query) | What::Event(query) => query,
        What::Speech => String::new(),
        What::Sound | What::Phrase => return,
    };
    if heard.is_empty() {
        return;
    }
    info!(target: "oracle", %heard, "⚡ turn interrupted");
    ctx.turn_ok();
    context.commit(TurnRecord { user, assistant: heard, unspoken, interrupted: true }).await;
}

/// A live turn was produced and played out in full.
async fn completed(ctx: &Ctx, context: &ContextEngine, turn: Live, heard: String, unspoken: String) {
    if let Some(kind) = turn.what.insert_kind() {
        ctx.events.emit(SessionEvent::InsertDelivered { kind });
    }
    let user = match turn.what {
        What::User(query) | What::Event(query) => {
            match (&turn.gen_err, heard.is_empty()) {
                (Some(e), true) => ctx.turn_failed(&format!("LLM: {e:#}")),
                (Some(e), false) => ctx.events.emit(SessionEvent::Error(format!("LLM reply cut short: {e:#}"))),
                (None, true) if turn.ledger.full_text().is_empty() => ctx.turn_failed("LLM returned an empty reply"),
                (None, true) => ctx.turn_failed("TTS produced no audio for the reply"),
                (None, false) => ctx.turn_ok(),
            }
            query
        }
        What::Speech if heard.is_empty() => {
            ctx.events.emit(SessionEvent::Warn("TTS produced no audio for the inserted speech".into()));
            return;
        }
        What::Speech => String::new(),
        What::Sound | What::Phrase => return,
    };
    if !unspoken.is_empty() {
        warn!(target: "oracle", %heard, %unspoken, "turn settled with words never played");
    }
    info!(target: "oracle", "✅ turn complete");
    context.commit(TurnRecord { user, assistant: heard, unspoken, interrupted: false }).await;
}

/// The user's words over an answer that went on: in the history after it,
/// marked so the LLM does not take them for a question still to answer.
async fn commit_asides(context: &ContextEngine, said: Vec<String>) {
    for said in said {
        info!(target: "oracle", %said, "📝 aside kept in the conversation");
        let user = format!("{said} [said while you were still answering; you went on with that answer]");
        context.commit(TurnRecord { user, assistant: String::new(), unspoken: String::new(), interrupted: false }).await;
    }
}

/// Barge-in teardown watchdog: abort the turn and make sure it is really gone.
async fn teardown(ctx: &Ctx, gen: &mut Owned<anyhow::Result<()>>) {
    gen.0.abort();
    let limit = Duration::from_millis(ctx.spec.bargein_teardown_timeout_ms);
    if tokio::time::timeout(limit, &mut gen.0).await.is_err() {
        warn!(target: "oracle", "turn did not tear down within {limit:?}");
        ctx.events.emit(SessionEvent::Warn(format!("barge-in teardown exceeded {limit:?}")));
    }
}

async fn sleep_until(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// Record, announce and queue one sentence; `false` once the Chorus let go.
async fn send(ctx: &Ctx, tx: &mpsc::Sender<String>, ledger: &Ledger, s: String) -> bool {
    ledger.generated(&s);
    ctx.events.emit(SessionEvent::AssistantSentence(s.clone()));
    tx.send(s).await.is_ok()
}

/// Verbatim speech: split into sentences for a fast first audio.
async fn speak(ctx: Ctx, text: String, tx: mpsc::Sender<String>, ledger: Arc<Ledger>) -> anyhow::Result<()> {
    let mut clause = Clause::new(ctx.spec.str_accumulator_min_len, ctx.spec.str_accumulator_max_len);
    for sentence in clause.push(&text).into_iter().chain(clause.flush()) {
        if !send(&ctx, &tx, &ledger, sentence).await {
            break;
        }
    }
    Ok(())
}

/// What a turn thinks with. The cache is only consulted for the user's queries.
struct Brain {
    ctx: Ctx,
    llm: Arc<Llm>,
    context: ContextEngine,
    cache: Option<Arc<SemanticCache>>,
    check: Arc<Check>,
}

/// The brain's turn: context engine → semantic cache → system 1 → brain.
///
/// - no cached answer close enough → the LLM answers on its own;
/// - a candidate → system 1 decides: **as-is** (spoken verbatim, no LLM) or
///   **as context** (the LLM answers, knowing it). The LLM stream is opened
///   with the candidate while system 1 decides, so "as context" costs no
///   extra latency; "as-is" drops the stream unread.
///
/// The cache lookup (an embedding call) runs *while* the plain LLM stream
/// opens, so a miss — the usual case — adds no wait; a hit discards it.
async fn think(brain: Brain, query: String, note: Option<String>, sentence_tx: mpsc::Sender<String>, ledger: Arc<Ledger>) -> anyhow::Result<()> {
    let Brain { ctx, llm, context, cache, check } = brain;
    // 1. Context engine: this turn's prompt.
    let mut prompt = context.compose(&query).await;
    if let Some(note) = note {
        prompt.system.push_str("\n\n");
        prompt.system.push_str(&note);
    }
    // 2. Semantic cache: a prepared answer to a question that means the same?
    //    Looked up while the plain answer's stream opens.
    let lookup = async {
        match &cache {
            Some(cache) => cache.recall(&query).await.unwrap_or_else(|e| {
                warn!(target: "oracle", "semantic cache lookup failed: {e:#}");
                None
            }),
            None => None,
        }
    };
    let (found, plain) = tokio::join!(lookup, llm.generate(&prompt));
    // 3. System 1 routes a candidate; 4. otherwise the brain (system 2) answers.
    let stream = match found {
        Some((hit, true)) => {
            let mut with_answer = prompt.clone();
            with_answer.system.push_str(&format!(
                "\n\nPrepared answer to a similar question (\"{}\"): \"{}\". Use it if it answers the user; otherwise answer normally.",
                hit.question, hit.answer
            ));
            // The conversation before this query, for system 1.
            let history = ChatPrompt { system: String::new(), messages: prompt.messages[..prompt.messages.len().saturating_sub(1)].to_vec() };
            let (as_is, stream) = tokio::join!(check.fits(&history, &query, &hit.question, &hit.answer), llm.generate(&with_answer));
            let route = if as_is { CacheRoute::AsIs } else { CacheRoute::AsContext };
            ctx.events.emit(SessionEvent::CacheLookup { score: hit.score, question: Some(hit.question.clone()), route });
            if as_is {
                info!(target: "oracle", question = %hit.question, score = hit.score, "📚 cached answer delivered as it is");
                let mut clause = Clause::new(ctx.spec.str_accumulator_min_len, ctx.spec.str_accumulator_max_len);
                for sentence in clause.push(&hit.answer).into_iter().chain(clause.flush()) {
                    if !send(&ctx, &sentence_tx, &ledger, sentence).await {
                        break;
                    }
                }
                return Ok(());
            }
            stream
        }
        found => {
            if let Some((best, _)) = found {
                ctx.events.emit(SessionEvent::CacheLookup { score: best.score, question: None, route: CacheRoute::Miss });
            }
            plain
        }
    };
    let mut stream = stream?;
    ctx.events.emit(SessionEvent::LlmStreaming(true));
    let mut clause = Clause::new(ctx.spec.str_accumulator_min_len, ctx.spec.str_accumulator_max_len);
    let mut tokens = 0usize;

    let mut result = Ok(());
    'stream: while let Some(item) = stream.next().await {
        let token = match item {
            Ok(t) => t,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        tokens += 1;
        ctx.events.emit(SessionEvent::AssistantToken(token.clone()));
        if tokens.is_multiple_of(8) {
            ctx.events.emit(SessionEvent::LlmTokenCount(tokens));
        }
        for sentence in clause.push(&token) {
            if !send(&ctx, &sentence_tx, &ledger, sentence).await {
                break 'stream; // Chorus dropped the turn
            }
        }
    }
    // Speak whatever was generated, even if the stream broke afterwards.
    if let Some(rest) = clause.flush() {
        send(&ctx, &sentence_tx, &ledger, rest).await;
    }
    ctx.events.emit(SessionEvent::LlmStreaming(false));
    ctx.events.emit(SessionEvent::LlmTokenCount(tokens));
    result
}
