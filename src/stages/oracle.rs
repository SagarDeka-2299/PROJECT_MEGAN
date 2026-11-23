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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::audio::Clause;
use crate::context::{ContextEngine, SemanticCache, TurnRecord};
use crate::events::{CacheRoute, Phase, SessionEvent};
use crate::resilience::{Check, Judge, Llm};
use crate::session::{Insert, InsertKind};
use crate::control::PipeTx;
use crate::stages::ledger::Ledger;
use crate::stages::scribe::{QuerySlot, OnAir};
use crate::stages::{Ctx, Owned, Shared, Trouble};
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
    /// The query is unfinished (the user went quiet mid-thought): the LLM
    /// asks them to go on instead of answering it.
    pub unfinished: Arc<std::sync::atomic::AtomicBool>,
    pub turn_tx: PipeTx<Turn>,
    /// The external agent's inserts, in order.
    pub inserts: Shared<mpsc::Receiver<Insert>>,
    /// System 1's phrases (filler, nudge, repair) for the open user turn.
    pub phrases: Shared<mpsc::Receiver<String>>,
    /// What the user said over a paused answer that then went on (system 1:
    /// no new reply needed): kept for the history, after that answer.
    pub asides: Shared<mpsc::UnboundedReceiver<Aside>>,
    /// Answers prepared by an external brain, looked up by meaning.
    pub cache: Option<Arc<SemanticCache>>,
    /// System 1's verdict on a cached answer: as-is or as context.
    pub check: Arc<Check>,
    /// System 1 on what was said over a reply, for the conversation state.
    pub judge: Judge,
    /// Where the answer being delivered is published (for a paused answer's verdict).
    pub on_air: OnAir,
    /// The voice takes the reply token by token: each LLM token goes to the
    /// Chorus as it arrives (sentences are still cut, for the ledger).
    pub tokens: bool,
}

/// Told to the LLM with an unfinished turn (the user went quiet after the filler).
const UNFINISHED: &str = "\n\nThe user stopped in the middle of what they were saying and has gone quiet: their last message is not finished. Do not answer it yet. In one short, natural sentence, invite them to finish their thought — as a person would in conversation (you may pick up their last words).";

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

/// Words the user said over an answer that went on, and where: after the
/// answer's first `heard` words (counted when they were said; `usize::MAX`:
/// not exactly known — after the answer).
#[derive(Debug, Clone)]
pub struct Aside {
    pub said: String,
    pub heard: usize,
}

struct Live {
    what: What,
    epoch: u64,
    ledger: Arc<Ledger>,
    gen_err: Option<anyhow::Error>,
    /// The user's asides during this answer: the answer is committed split
    /// where each was said.
    asides: Vec<Aside>,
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
    Aside(Option<Aside>),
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
    // A call with a conversation state opens it.
    if let Some(c) = context.conversation() {
        c.attach(ctx.events.clone());
        queue.push_back(match c.fixed_reply() {
            Some(say) => Insert::Speech(say),
            None => Insert::Event("The call has just connected. Open the conversation now.".into()),
        });
    }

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
                    teardown(&mut task).await;
                }
                // What was heard ends where playback was cut (held), not now.
                let cut = ctx.halt.cut().unwrap_or_else(Instant::now);
                for mut turn in live.drain(..) {
                    let (heard, unspoken) = turn.ledger.split_at(cut);
                    let said = std::mem::take(&mut turn.asides);
                    interrupted(&ctx, &io.slot, &context, turn, heard, unspoken, said).await;
                }
                if let Some(c) = context.conversation() {
                    c.turn_over(false);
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
                    // A filler is not a reply.
                    if let Some(c) = context.conversation().filter(|_| !matches!(turn.what, What::Phrase | What::Sound)) {
                        c.reply_played(&turn.ledger.full_text());
                    }
                    let (heard, unspoken) = turn.ledger.split_at(Instant::now());
                    let said = std::mem::take(&mut turn.asides);
                    if let Some(t) = completed(&ctx, &context, turn, heard, unspoken, said).await {
                        phrase = Some(t.phrase().to_string()); // said once nothing else is live
                    }
                }
                if live.is_empty() {
                    ctx.halt.end_turn();
                    ctx.events.phase(Phase::Listening);
                    if let Some(c) = context.conversation() {
                        c.turn_over(true);
                        if c.closing_due() {
                            queue.push_back(match c.fixed_reply() {
                                Some(say) => Insert::Speech(say),
                                None => Insert::Event("The call has reached its end. Close it in one short sentence.".into()),
                            });
                        }
                        // Said over the reply, which went on. It may be the answer.
                        if let Some(words) = c.take_overheard() {
                            tokio::spawn(answered_in_passing(c, context.clone(), io.judge.clone(), io.slot.clone(), io.brain.clone(), words));
                        }
                    }
                }
            }
            Step::UserTurn => user_ready = true,
            Step::Inserted(insert) => queue.push_back(insert),
            Step::InsertsClosed => inserts_open = false,
            // Stale if VESPER is already busy (a reply on its way or playing).
            Step::Phrase(Some(p)) => phrase = (live.is_empty() && producing.is_none()).then_some(p),
            Step::Phrase(None) => phrases_open = false,
            // It belongs inside the answer it was said over (the one on air); with
            // none left, it goes in now.
            Step::Aside(Some(said)) => {
                if let Some(c) = context.conversation() {
                    c.overhear(&said.said);
                }
                match live.iter_mut().find(|l| !matches!(l.what, What::Phrase)) {
                    Some(turn) => turn.asides.push(said),
                    None => commit_asides(&context, vec![said]).await,
                }
            }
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
    let llm_turn = |query: String, note: Option<String>, cache: Option<Arc<SemanticCache>>, user_turn: bool| {
        let brain = Brain { ctx: ctx.clone(), llm: llm.clone(), judge: io.judge.clone(), context: context.clone(), cache, check: io.check.clone(), tokens: io.tokens };
        Owned(tokio::spawn(think(brain, query, note, user_turn, sentence_tx.clone(), ledger.clone())))
    };
    // A reply can follow audio still playing: the LLM is told what that says.
    let still_saying = || {
        let playing: Vec<String> = live.iter().map(|l| l.ledger.full_text()).filter(|t| !t.is_empty()).collect();
        (!playing.is_empty()).then(|| format!("You are still saying: \"{}\". Your reply follows it directly.", playing.join(" ")))
    };
    let (what, body, task) = match next {
        Next::User(query) => {
            let unfinished = io.unfinished.swap(false, std::sync::atomic::Ordering::SeqCst);
            info!(target: "oracle", %query, unfinished, "💭 turn start");
            // A prepared answer knows nothing of the conversation state.
            let cache = io.cache.clone().filter(|_| context.conversation().is_none());
            // Unfinished, but with what the conversation was waiting for: a turn like any other.
            let unfinished = unfinished && !context.conversation().is_some_and(|c| c.prepared_moves(&query));
            let task = if unfinished { llm_turn(query.clone(), Some(UNFINISHED.into()), None, false) } else { llm_turn(query.clone(), still_saying(), cache, true) };
            (What::User(query), Body::Sentences(sentences), Some(task))
        }
        Next::Phrase(text) => {
            info!(target: "oracle", phrase = %text, "💬 phrase");
            ctx.halt.seal(); // said to its end: talking over it does not cut it
            ctx.events.emit(SessionEvent::PhraseSaid { text: text.clone() });
            (What::Phrase, Body::Phrase(text), None)
        }
        Next::Insert(insert) => {
            let kind = insert.kind();
            let (what, body, task, text) = match insert {
                Insert::Event(event) => {
                    let query = format!("[external event — not said by the user] {event}");
                    let task = llm_turn(query.clone(), still_saying(), None, false);
                    (What::Event(query), Body::Sentences(sentences), Some(task), event)
                }
                Insert::Speech(text) => {
                    if context.conversation().is_some_and(|c| c.uninterruptible_here()) {
                        ctx.halt.seal();
                    }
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
async fn interrupted(ctx: &Ctx, slot: &QuerySlot, context: &ContextEngine, turn: Live, heard: String, unspoken: String, asides: Vec<Aside>) {
    if let Some(kind) = turn.what.insert_kind() {
        ctx.events.emit(SessionEvent::InsertDropped { kind });
    }
    let user = match turn.what {
        What::User(query) if heard.is_empty() => {
            // False start: nothing reached the user — give the query back so
            // what they say next is merged with it into one turn.
            info!(target: "oracle", "↩️ interrupted before any audio — query restored");
            if let Some(c) = context.conversation() {
                c.undo_turn(); // those words go round again
            }
            {
                let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
                *slot = Some(match slot.take() {
                    Some(newer) => format!("{query} {newer}"),
                    None => query,
                });
            }
            return commit_asides(context, asides).await;
        }
        What::User(query) | What::Event(query) => query,
        What::Speech => String::new(),
        What::Sound | What::Phrase => return commit_asides(context, asides).await,
    };
    if heard.is_empty() {
        return commit_asides(context, asides).await;
    }
    info!(target: "oracle", %heard, "⚡ turn interrupted");
    ctx.turn_ok();
    commit_split(context, user, heard, unspoken, true, asides).await;
}

/// A live turn was produced and played out in full. Returns the broken
/// part to say aloud, when the brain failed it (the Chorus says its own).
async fn completed(ctx: &Ctx, context: &ContextEngine, turn: Live, heard: String, unspoken: String, asides: Vec<Aside>) -> Option<Trouble> {
    if let Some(kind) = turn.what.insert_kind() {
        ctx.events.emit(SessionEvent::InsertDelivered { kind });
    }
    let brain = Trouble::Brain.phrase();
    let mut trouble = None;
    let user = match turn.what {
        What::User(query) | What::Event(query) => {
            match (&turn.gen_err, heard.is_empty()) {
                (Some(e), true) => {
                    ctx.turn_failed(&format!("{brain} (LLM: {e:#})"));
                    trouble = Some(Trouble::Brain);
                }
                (Some(e), false) => {
                    ctx.events.emit(SessionEvent::Error(format!("{brain} (LLM reply cut short: {e:#})")));
                    trouble = Some(Trouble::Brain);
                }
                (None, true) if turn.ledger.full_text().is_empty() => {
                    ctx.turn_failed(&format!("{brain} (LLM returned an empty reply)"));
                    trouble = Some(Trouble::Brain);
                }
                (None, true) => ctx.turn_failed(&format!("{} (TTS produced no audio for the reply)", Trouble::VocalCord.phrase())),
                (None, false) => ctx.turn_ok(),
            }
            query
        }
        What::Speech if heard.is_empty() => {
            ctx.events.emit(SessionEvent::Warn("TTS produced no audio for the inserted speech".into()));
            commit_asides(context, asides).await;
            return None;
        }
        What::Speech => String::new(),
        What::Sound | What::Phrase => {
            commit_asides(context, asides).await;
            return None;
        }
    };
    if !unspoken.is_empty() {
        warn!(target: "oracle", %heard, %unspoken, "turn settled with words never played");
    }
    info!(target: "oracle", "✅ turn complete");
    commit_split(context, user, heard, unspoken, false, asides).await;
    trouble
}

/// How an aside reads in the history: marked so the LLM does not take it for
/// a question still to answer.
fn aside_text(said: &str) -> String {
    format!("{said} [said while you were still answering; you went on with that answer]")
}

/// The turn, split where each aside was said: the answer up to the first
/// aside, the aside, the answer from there to the next, …, the rest (with
/// what was never heard, and whether it was cut off).
async fn commit_split(context: &ContextEngine, mut user: String, heard: String, unspoken: String, interrupted: bool, mut asides: Vec<Aside>) {
    asides.sort_by_key(|a| a.heard);
    let words: Vec<&str> = heard.split_whitespace().collect();
    let mut done = 0; // words of `heard` committed
    for aside in asides {
        // The answer heard when it was said (never past what was heard in the end).
        let upto = aside.heard.clamp(done, words.len());
        context.commit(TurnRecord { user: std::mem::take(&mut user), assistant: words[done..upto].join(" "), unspoken: String::new(), interrupted: false }).await;
        info!(target: "oracle", said = %aside.said, after_words = upto, "📝 aside kept where it was said");
        user = aside_text(&aside.said);
        done = upto;
    }
    context.commit(TurnRecord { user, assistant: words[done..].join(" "), unspoken, interrupted }).await;
}

/// Asides with no answer to sit in: in the history as they are.
async fn commit_asides(context: &ContextEngine, asides: Vec<Aside>) {
    for aside in asides {
        info!(target: "oracle", said = %aside.said, "📝 aside kept in the conversation");
        context.commit(TurnRecord { user: aside_text(&aside.said), assistant: String::new(), unspoken: String::new(), interrupted: false }).await;
    }
}


/// Barge-in teardown: abort the turn and wait until it is really gone.
async fn teardown(gen: &mut Owned<anyhow::Result<()>>) {
    gen.0.abort();
    let _ = (&mut gen.0).await;
}

async fn sleep_until(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// Record and announce one sentence.
fn record(ctx: &Ctx, ledger: &Ledger, s: &str) {
    ledger.generated(s);
    ctx.events.emit(SessionEvent::AssistantSentence(s.to_string()));
}

/// Record, announce and queue one sentence; `false` once the Chorus let go.
async fn send(ctx: &Ctx, tx: &mpsc::Sender<String>, ledger: &Ledger, s: String) -> bool {
    record(ctx, ledger, &s);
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

/// Words said over a reply that went on: if they move the conversation (a
/// value, a yes to the read-back), they are the user's turn now it is over.
async fn answered_in_passing(c: Arc<crate::conversation::Conversation>, context: ContextEngine, judge: Judge, slot: QuerySlot, brain: Arc<Notify>, words: String) {
    let history = context.history().await;
    let verdict = judge.judge(&history, &words, &c.questions()).await.ok().and_then(|v| v.state);
    let Some(verdict) = verdict.filter(|v| v.moves_it()) else { return };
    let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_some() {
        c.overhear(&words); // they went on: those words are judged with what they said next
        return;
    }
    c.prepare(&words, verdict);
    *slot = Some(words);
    drop(slot);
    brain.notify_one();
}

/// A fork's or an AI call's work, while the reply waits: all of it at once.
async fn run_work(c: &crate::conversation::Conversation, llm: &Llm, judge: &Judge, ctx: &Ctx, tx: &mpsc::Sender<String>, ledger: &Ledger) {
    use crate::conversation::TaskKind;
    while let Some(job) = c.work_due() {
        if !job.say.trim().is_empty() {
            send(ctx, tx, ledger, job.say.clone()).await;
        }
        let names: Vec<String> = job.tasks.iter().flat_map(|t| match &t.what {
            TaskKind::Decide { asks, .. } => asks.iter().flat_map(|(_, q)| q.written()).collect(),
            _ => vec![t.writes.clone()],
        }).collect();
        let tasks = job.tasks.into_iter().map(|task| async move {
            let started = Instant::now();
            let ms = || started.elapsed().as_millis() as u64;
            let result = match task.what {
                TaskKind::Done(result) => Ok(result),
                TaskKind::Fail(e) => Err(e),
                TaskKind::Prompt(prompt) => ask(llm, &ctx.media, &prompt, None).await,
                TaskKind::PromptWith { prompt, tool } => ask(llm, &ctx.media, &prompt, Some(Arc::new(MustCall::new(tool)))).await,
                TaskKind::Structured { prompt, schema } => ask_json(llm, &ctx.media, &prompt, &schema).await,
                TaskKind::Tool { name, args } => llm.run_tool(&name, &args).await.map_err(|e| format!("{e:#}")).and_then(tool_reply),
                TaskKind::Decide { state, questions, asks } => {
                    let answers = judge.ask(&ctx.media.parts(&state), &questions).await.map_err(|e| format!("{e:#}"));
                    return asks.into_iter().flat_map(|(key, q)| q.answers(&key, answers.as_ref()).into_iter().map(|(w, r)| (w, r, ms())).collect::<Vec<_>>()).collect::<Vec<_>>();
                }
            };
            vec![(task.writes, result, ms())]
        });
        // All at once: done when all are, or at the first failure, or (`any`) at the first success.
        let any = job.any;
        let gathered = async move {
            let mut running: futures::stream::FuturesUnordered<_> = tasks.collect();
            let mut done = Vec::new();
            while let Some(results) = running.next().await {
                let (ok, failed) = (results.iter().any(|(_, r, _)| r.is_ok()), results.iter().any(|(_, r, _)| r.is_err()));
                done.extend(results);
                if (any && ok) || (!any && failed) {
                    break; // the rest are dropped: their variables stay as they were
                }
            }
            done
        };
        let results = tokio::time::timeout(job.timeout, gathered).await.unwrap_or_else(|_| {
            names.into_iter().map(|n| (n, Err("it took too long".to_string()), job.timeout.as_millis() as u64)).collect()
        });
        c.work_done(results);
    }
}

/// A tool's failure comes back as its text.
fn tool_reply(reply: String) -> Result<String, String> {
    match serde_json::from_str::<serde_json::Value>(&reply).ok().and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string)) {
        Some(e) => Err(e),
        None => Ok(reply),
    }
}

/// Makes the model call one of the configured tools, once, before it answers.
struct MustCall {
    tool: String,
    called: AtomicBool,
}

impl MustCall {
    fn new(tool: String) -> Self {
        Self { tool, called: AtomicBool::new(false) }
    }
}

impl crate::traits::LocalTools for MustCall {
    fn declarations(&self) -> Vec<serde_json::Value> {
        Vec::new() // it is already offered: all the configured tools are
    }

    fn forced(&self) -> Vec<String> {
        if self.called.load(Ordering::SeqCst) { Vec::new() } else { vec![self.tool.clone()] }
    }

    fn call(&self, name: &str, _arguments: &str) -> Option<crate::traits::ToolOutcome> {
        self.called.fetch_or(name == self.tool, Ordering::SeqCst);
        None // the configured tool runs
    }
}

/// One silent LLM answer as JSON in `schema` (`{"value": …}`): its value, as
/// text for a text variable, else as JSON.
async fn ask_json(llm: &Llm, media: &crate::media::Media, prompt: &str, schema: &serde_json::Value) -> Result<String, String> {
    let mut stream = llm.generate_json("Answer with the result only, as JSON.", &media.parts(prompt), schema).await.map_err(|e| format!("{e:#}"))?;
    let mut answer = String::new();
    while let Some(token) = stream.next().await {
        answer.push_str(&token.map_err(|e| format!("{e:#}"))?);
    }
    let json: serde_json::Value = serde_json::from_str(answer.trim()).map_err(|_| format!("the answer was not the asked shape: {answer}"))?;
    match &json["value"] {
        serde_json::Value::Null => Err(format!("the answer was not the asked shape: {answer}")),
        serde_json::Value::String(s) => Ok(s.clone()),
        v => Ok(v.to_string()),
    }
}

/// One silent LLM answer, hearing and seeing the media the prompt names.
async fn ask(llm: &Llm, media: &crate::media::Media, prompt: &str, tool: Option<Arc<MustCall>>) -> Result<String, String> {
    const SYSTEM: &str = "Answer with the result only.";
    let parts = media.parts(prompt);
    let stream = if parts.iter().all(crate::media::Part::is_text) {
        let tool = tool.map(|t| t as Arc<dyn crate::traits::LocalTools>);
        llm.generate_with(&ChatPrompt::single(SYSTEM, prompt), tool).await
    } else {
        llm.generate_parts(SYSTEM, &parts).await
    };
    let mut stream = stream.map_err(|e| format!("{e:#}"))?;
    let mut answer = String::new();
    while let Some(token) = stream.next().await {
        answer.push_str(&token.map_err(|e| format!("{e:#}"))?);
    }
    Ok(answer)
}

/// What a turn thinks with. The cache is only consulted for the user's queries.
struct Brain {
    ctx: Ctx,
    llm: Arc<Llm>,
    /// System 1, for a flow's own questions.
    judge: Judge,
    context: ContextEngine,
    cache: Option<Arc<SemanticCache>>,
    check: Arc<Check>,
    tokens: bool,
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
async fn think(brain: Brain, query: String, note: Option<String>, user_turn: bool, sentence_tx: mpsc::Sender<String>, ledger: Arc<Ledger>) -> anyhow::Result<()> {
    // Conversation state: system 1 read the user's words in the turn judge's call.
    let conversation = brain.context.conversation();
    let Brain { ctx, llm, judge, context, .. } = &brain;
    if let Some(c) = conversation.as_ref().filter(|_| user_turn) {
        let verdict = c.take_prepared(&query);
        c.read_back_played().await;
        c.begin_turn(verdict);
        // A fixed reply follows: what the user mentioned still gets saved.
        if c.silent() {
            match llm.generate_with(&context.compose(&query).await, Some(c.clone())).await {
                Ok(mut tools) => while tools.next().await.is_some() {},
                Err(e) => warn!(target: "oracle", "conversation values not saved: {e:#}"),
            }
            c.settle_turn();
        }
    }
    let mut note = note;
    loop {
        if let Some(c) = &conversation {
            run_work(c, llm, judge, ctx, &sentence_tx, &ledger).await;
            if c.uninterruptible_here() {
                ctx.halt.seal();
            }
            if let Some(say) = Some(c).filter(|_| user_turn).and_then(|c| c.take_reply()) {
                return speak(ctx.clone(), say, sentence_tx, ledger).await;
            }
        }
        let result = answer(&brain, &query, note.take(), &sentence_tx, &ledger).await;
        let Some(c) = &conversation else { return result };
        c.settle_turn();
        // The tool calls reached a fixed reply, or work to do first.
        if let Some(say) = c.take_say_now() {
            if c.uninterruptible_here() {
                ctx.halt.seal();
            }
            return speak(ctx.clone(), say, sentence_tx, ledger).await;
        }
        if c.work_due().is_none() {
            return result;
        }
    }
}

/// The brain's answer: context engine → semantic cache → system 1 → LLM.
async fn answer(brain: &Brain, query: &str, note: Option<String>, sentence_tx: &mpsc::Sender<String>, ledger: &Arc<Ledger>) -> anyhow::Result<()> {
    let Brain { ctx, llm, context, cache, check, tokens: by_token, .. } = brain;
    let (conversation, by_token) = (context.conversation(), *by_token);
    // 1. Context engine: this turn's prompt.
    let mut prompt = context.compose(query).await;
    if let Some(note) = note {
        prompt.system.push_str("\n\n");
        prompt.system.push_str(&note);
    }
    // 2. Semantic cache: a prepared answer to a question that means the same?
    //    Looked up while the plain answer's stream opens.
    let lookup = async {
        match cache {
            Some(cache) => cache.recall(query).await.unwrap_or_else(|e| {
                warn!(target: "oracle", "semantic cache lookup failed: {e:#}");
                None
            }),
            None => None,
        }
    };
    let tools = conversation.clone().map(|c| c as Arc<dyn crate::traits::LocalTools>);
    let (found, plain) = tokio::join!(lookup, llm.generate_with(&prompt, tools));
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
            let (as_is, stream) = tokio::join!(check.fits(&history, query, &hit.question, &hit.answer), llm.generate(&with_answer));
            let route = if as_is { CacheRoute::AsIs } else { CacheRoute::AsContext };
            ctx.events.emit(SessionEvent::CacheLookup { score: hit.score, question: Some(hit.question.clone()), route });
            if as_is {
                info!(target: "oracle", question = %hit.question, score = hit.score, "📚 cached answer delivered as it is");
                let mut clause = Clause::new(ctx.spec.str_accumulator_min_len, ctx.spec.str_accumulator_max_len);
                for sentence in clause.push(&hit.answer).into_iter().chain(clause.flush()) {
                    if !send(ctx, sentence_tx, ledger, sentence).await {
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
        // A voice that takes tokens gets each one now; the sentences are cut
        // all the same, for the ledger and the transcript.
        if by_token && sentence_tx.send(token.clone()).await.is_err() {
            break 'stream; // Chorus dropped the turn
        }
        for sentence in clause.push(&token) {
            if by_token {
                record(ctx, ledger, &sentence);
            } else if !send(ctx, sentence_tx, ledger, sentence).await {
                break 'stream; // Chorus dropped the turn
            }
        }
    }
    // Speak whatever was generated, even if the stream broke afterwards.
    if let Some(rest) = clause.flush() {
        if by_token {
            record(ctx, ledger, &rest);
        } else {
            send(ctx, sentence_tx, ledger, rest).await;
        }
    }
    ctx.events.emit(SessionEvent::LlmStreaming(false));
    ctx.events.emit(SessionEvent::LlmTokenCount(tokens));
    result
}
