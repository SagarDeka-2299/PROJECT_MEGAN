//! # Stage 7 — `oracle` — the turn controller
//!
//! **ORACLE — Online Reasoning And Conversational Language Engine.** Python's
//! `thinking_loop`: wait for the gate, take the query, start the turn as its
//! own task, then wait until the turn *settles*:
//!
//! - **completed** — generation done, synthesis done, last audio played out;
//! - **interrupted** — the user barged in: the turn task is aborted (with a
//!   teardown deadline), and the context engine records only the **heard prefix** plus the
//!   unspoken rest. If nothing was heard yet (a false start), the query goes
//!   back into the slot so the user's continuation merges with it;
//! - **killed** — session shutdown.
//!
//! The turn task composes the prompt, streams the LLM through [`Clause`] and
//! feeds sentences to the Chorus via a per-turn queue; dropping that queue is
//! Python's "clear the text queue". If the turn judge supplied a **filler**
//! for this exact query, it is spoken first while the LLM thinks, and the LLM
//! is told it was already said.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::audio::Clause;
use crate::events::{Phase, SessionEvent};
use crate::context::{ContextEngine, TurnRecord};
use crate::resilience::Llm;
use crate::stages::ledger::Ledger;
use crate::stages::scribe::{QuerySlot, VerdictTx};
use crate::stages::{Ctx, Owned};

/// One assistant reply handed to the Chorus.
pub struct Turn {
    /// Barge-in epoch the turn belongs to; stale once the epoch moves on.
    pub epoch: u64,
    pub sentences: mpsc::Receiver<String>,
    pub ledger: Arc<Ledger>,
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
    pub turn_tx: mpsc::Sender<Turn>,
    /// The turn judge's latest ruling (read for the filler, then cleared).
    pub verdict: VerdictTx,
}

enum Outcome {
    Completed,
    Interrupted,
    Killed,
}

pub async fn oracle_loop(ctx: Ctx, io: OracleIo, llm: Arc<Llm>, context: ContextEngine) {
    info!(target: "oracle", "🧠 Oracle online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            _ = io.brain.notified() => {}
        }
        let Some(query) = io.slot.lock().unwrap_or_else(|p| p.into_inner()).take() else {
            continue; // silent / phantom fire
        };
        let filler = io
            .verdict
            .send_replace(None)
            .filter(|j| j.query == query && j.verdict.complete)
            .and_then(|j| j.verdict.filler)
            .filter(|f| !f.trim().is_empty());

        let epoch = ctx.halt.epoch();
        ctx.halt.begin_turn();
        ctx.events.phase(Phase::Thinking);
        info!(target: "oracle", %query, "💭 turn start");

        let ledger = Arc::new(Ledger::default());
        let (sentence_tx, sentences) = mpsc::channel(ctx.spec.text_queue_capacity);
        if io.turn_tx.send(Turn { epoch, sentences, ledger: ledger.clone() }).await.is_err() {
            break;
        }
        let mut gen = Owned(tokio::spawn(think(ctx.clone(), llm.clone(), context.clone(), query.clone(), filler, sentence_tx, ledger.clone())));
        let (outcome, gen_err) = settle(&ctx, epoch, &mut gen, &ledger).await;
        let (heard, unspoken) = ledger.split_at(Instant::now());

        match outcome {
            Outcome::Killed => break,
            Outcome::Interrupted if heard.is_empty() => {
                // False start: nothing reached the user — give the query back so
                // what they say next is merged with it into one turn.
                info!(target: "oracle", "↩️ interrupted before any audio — query restored");
                let mut slot = io.slot.lock().unwrap_or_else(|p| p.into_inner());
                *slot = Some(match slot.take() {
                    Some(newer) => format!("{query} {newer}"),
                    None => query,
                });
            }
            Outcome::Interrupted => {
                info!(target: "oracle", %heard, "⚡ turn interrupted");
                ctx.turn_ok();
                context.commit(TurnRecord { user: query, assistant: heard, unspoken, interrupted: true }).await;
            }
            Outcome::Completed => {
                ctx.halt.end_turn();
                ctx.events.phase(Phase::Listening);
                match (&gen_err, heard.is_empty()) {
                    (Some(e), true) => ctx.turn_failed(&format!("LLM: {e:#}")),
                    (Some(e), false) => ctx.events.emit(SessionEvent::Error(format!("LLM reply cut short: {e:#}"))),
                    (None, true) if ledger.full_text().is_empty() => ctx.turn_failed("LLM returned an empty reply"),
                    (None, true) => ctx.turn_failed("TTS produced no audio for the reply"),
                    (None, false) => ctx.turn_ok(),
                }
                info!(target: "oracle", "✅ turn complete");
                context.commit(TurnRecord { user: query, assistant: heard, unspoken, interrupted: false }).await;
            }
        }
    }
    info!(target: "oracle", "🔇 Oracle stopped");
}

/// Wait until the turn completes, is interrupted, or the session dies.
async fn settle(
    ctx: &Ctx,
    epoch: u64,
    gen: &mut Owned<anyhow::Result<()>>,
    ledger: &Ledger,
) -> (Outcome, Option<anyhow::Error>) {
    let mut gen_err = None;
    let mut gen_done = false;
    loop {
        let played_out = if gen_done { ledger.playback_end() } else { None };
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => return (Outcome::Killed, gen_err),
            _ = ctx.halt.interrupted(epoch) => {
                if !gen_done {
                    teardown(ctx, gen).await;
                }
                return (Outcome::Interrupted, gen_err);
            }
            r = &mut gen.0, if !gen_done => {
                gen_done = true;
                gen_err = match r {
                    Ok(r) => r.err(),
                    Err(e) => Some(anyhow::anyhow!("turn task failed: {e}")),
                };
            }
            _ = ledger.changed.notified() => {}
            _ = sleep_until(played_out), if played_out.is_some() => return (Outcome::Completed, gen_err),
        }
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

/// The turn task: filler → compose → stream LLM → split sentences → Chorus queue.
#[allow(clippy::too_many_arguments)]
async fn think(
    ctx: Ctx,
    llm: Arc<Llm>,
    context: ContextEngine,
    query: String,
    filler: Option<String>,
    sentence_tx: mpsc::Sender<String>,
    ledger: Arc<Ledger>,
) -> anyhow::Result<()> {
    let send = |s: String| {
        let (tx, ledger, events) = (&sentence_tx, &ledger, &ctx.events);
        async move {
            ledger.generated(&s);
            events.emit(SessionEvent::AssistantSentence(s.clone()));
            tx.send(s).await.is_ok()
        }
    };
    let mut prompt = context.compose(&query).await;
    if let Some(f) = filler {
        // Speak it now; the LLM continues from it instead of repeating it.
        prompt.system.push_str(&format!(
            "\n\nYou have already said to the user: \"{f}\". Continue naturally from there without repeating it."
        ));
        send(f).await;
    }
    let mut stream = llm.generate(&prompt).await?;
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
            if !send(sentence).await {
                break 'stream; // Chorus dropped the turn
            }
        }
    }
    // Speak whatever was generated, even if the stream broke afterwards.
    if let Some(rest) = clause.flush() {
        send(rest).await;
    }
    ctx.events.emit(SessionEvent::LlmStreaming(false));
    ctx.events.emit(SessionEvent::LlmTokenCount(tokens));
    result
}
