//! # Stage 3+4 — `scribe` — ASR, turn judge, end-of-turn routing
//!
//! **SCRIBE — Speech-to-Character Recognition & Inference Back-End.** Python's
//! `transcriber_loop`: transcribe each speech segment and merge it into the
//! single-slot user query (`Queue(maxsize=1)`): while the Oracle has not taken
//! the query yet, new segments append to it; once taken, a new query starts.
//!
//! The turn ends — and the brain is woken — once the **silence timeout** has
//! run out (Pulse marks the last segment `end_of_turn`; being FIFO, every
//! earlier segment is transcribed by then, so the STT is free):
//!
//! - **turn judge armed** (fast path) — only then does the judge (system 1)
//!   rule, once, on the whole query, reading the conversation from the
//!   context engine. *Complete* → the brain starts now. *Not complete* → its
//!   filler phrase (if any) goes to the Oracle, which says it as a turn of
//!   its own — the user cuts it like any speech; the TTS phrase cache plays a
//!   repeat without a synthesis call — and the turn waits for more words
//!   (judged again at their timeout), however long that takes;
//! - **no judge**, a query too short to judge, or the judge failing (slow
//!   path) — the timeout ends the turn by itself.
//!
//! A ruling counts only if nothing newer was said meanwhile — a stale verdict
//! must never end a turn the user is still adding to.
//!
//! **Held playback** (a sound over the agent, see Pulse): with the next
//! transcription, **system 1** weighs the paused answer (heard / unspoken)
//! against what the user said — continue it (release the hold; a backchannel
//! like "uh-huh" is not a new query) or drop it for a new answer (confirm the
//! barge-in). Without system 1, or if it fails: no words → continue, words →
//! new answer. The pause waits for that verdict however long it takes; an STT
//! failure counts as a barge-in (and VESPER says its hearing is broken).

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::context::ContextEngine;
use crate::events::{GatePath, SessionEvent};
use crate::resilience::{Check, Judge, Stt};
use crate::stages::ledger::Ledger;
use crate::stages::oracle::Aside;
use crate::stages::pulse::Speech;
use crate::stages::{Ctx, Heartbeat, Shared, Trouble};
use crate::traits::{FillerBank, Resume, TurnVerdict};

/// The shared single-slot user query.
pub type QuerySlot = Arc<Mutex<Option<String>>>;

/// The ledger of the answer being delivered (set by the Oracle), so a paused
/// answer can be weighed: what was heard, what is left.
pub type OnAir = Arc<Mutex<Option<Arc<Ledger>>>>;

pub struct ScribeIo {
    pub seg_rx: Shared<mpsc::UnboundedReceiver<Speech>>,
    pub slot: QuerySlot,
    /// Set with the end of an unfinished turn: the LLM asks the user to go on.
    pub unfinished: Arc<std::sync::atomic::AtomicBool>,
    /// Pulse: the user said more than ASR has been sent.
    pub unsent: watch::Receiver<bool>,
    /// Wakes the Oracle: the turn is over.
    pub brain: Arc<Notify>,
    /// System 1's phrases (filler, nudge, repair), for the Oracle to say.
    pub phrases: mpsc::Sender<String>,
    /// Words over a paused answer that goes on: the Oracle keeps them for the history.
    pub asides: mpsc::UnboundedSender<Aside>,
    /// The user's fillers: a short backchannel that let the answer go on is learned.
    pub fillers: Option<Arc<dyn FillerBank>>,
    /// The answer being delivered, and system 1 to weigh it when paused.
    pub on_air: OnAir,
    pub check: Arc<Check>,
}

pub async fn scribe_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: ScribeIo, stt: Arc<Stt>, judge: Judge, context: ContextEngine) {
    let spec = ctx.spec.clone();
    let mut seg_rx = io.seg_rx.lock().await;
    let mut judging: JoinSet<(String, anyhow::Result<TurnVerdict>)> = JoinSet::new();
    let slot_is = |q: &str| io.slot.lock().unwrap_or_else(|p| p.into_inner()).as_deref() == Some(q);
    let fire = |path: GatePath| {
        // Only a real query ends a turn (a second trigger for an already
        // taken query finds the slot empty).
        if io.slot.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
            info!(target: "scribe", path = path.label(), "🟢 end of turn");
            ctx.events.emit(SessionEvent::GateFired { path });
            io.brain.notify_one();
        }
    };

    let confirm = |why: &str| {
        if ctx.halt.confirm() {
            info!(target: "scribe", "⚡ barge-in ({why})");
            ctx.events.emit(SessionEvent::BargeIn);
        }
    };

    // With the judge armed, the silence timeout only *asks* for its ruling:
    // complete → answer; not complete → the filler it picked, at once (it
    // cannot be cut), then wait for more words — dead air for `nudge_after_ms`
    // after the filler and the LLM asks the user to go on (it never answers
    // half a question); words that make no sense → the repair it picked
    // ("Sorry?"), once in a row, and the words are dropped.
    let mut ruled: Option<(String, TurnVerdict)> = None; // the last ruling, on this query
    let mut ended = false; // the silence timeout passed for the pending query
    let mut filled: Option<String> = None; // the query that already got its filler
    // When the dead air is checked; `after_filler`: the filler may still be
    // playing (the dead air counts from its end).
    let mut nudge_at: Option<tokio::time::Instant> = None;
    let mut after_filler = false;
    let go_on_after = std::time::Duration::from_millis(spec.nudge_after_ms);
    // A repair was just asked: the next unclear words go to the LLM anyway
    // (the STT may simply keep mishearing them).
    let mut asked_again = false;
    let pending = || io.slot.lock().unwrap_or_else(|p| p.into_inner()).clone();
    // A conversation state needs every answer judged, however short ("Yes.").
    let judged_at = if context.conversation().is_some() { 0 } else { spec.judge_min_chars };
    let judge_now = |judging: &mut JoinSet<_>, query: String| {
        ctx.events.emit(SessionEvent::TurnJudging);
        let (judge, context) = (judge.clone(), context.clone());
        judging.spawn(async move {
            let history = context.history().await;
            let questions = context.conversation().map(|c| c.questions()).unwrap_or_default();
            let verdict = judge.judge(&history, &query, &questions).await;
            (query, verdict)
        });
    };

    // A streaming STT's words as the user speaks, for display.
    let mut hearing = stt.hearing();

    info!(target: "scribe", judge = judge.armed(), "✍️ Scribe online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            changed = async { hearing.as_mut().expect("guarded").changed().await }, if hearing.is_some() => match changed {
                Ok(()) => {
                    let words = hearing.as_mut().map(|h| h.borrow_and_update().clone()).unwrap_or_default();
                    ctx.events.emit(SessionEvent::UserHearing(words));
                }
                Err(_) => hearing = None, // the provider is gone
            },

            _ = tokio::time::sleep_until(nudge_at.unwrap_or_else(tokio::time::Instant::now)), if nudge_at.is_some() => {
                nudge_at = None;
                if *io.unsent.borrow() || !seg_rx.is_empty() || pending().is_none() {
                    after_filler = false;
                    continue; // they went on, or the turn is over
                }
                if after_filler {
                    // The dead air counts from the filler's end.
                    if ctx.halt.is_turn_active() {
                        nudge_at = Some(tokio::time::Instant::now() + FILLER_POLL);
                    } else {
                        after_filler = false;
                        nudge_at = Some(tokio::time::Instant::now() + go_on_after);
                    }
                    continue;
                }
                info!(target: "scribe", "🤐 unfinished turn went quiet — the LLM asks them to go on");
                io.unfinished.store(true, std::sync::atomic::Ordering::SeqCst);
                ended = false;
                fire(GatePath::Unfinished);
            }

            Some(done) = judging.join_next() => match done {
                Ok((query, Ok(verdict))) => {
                    if !slot_is(&query) {
                        // Stale: the user said more, or the query changed under it (a
                        // false start's query came back): judged again if the silence
                        // timer has already run out for it (else at its end).
                        if judging.is_empty() && ended {
                            if let Some(q) = pending().filter(|q| q.chars().count() >= judged_at) {
                                judge_now(&mut judging, q);
                            }
                        }
                        continue;
                    }
                    ctx.events.emit(SessionEvent::TurnJudged { complete: verdict.complete, filler: verdict.filler.clone(), garbled: verdict.repair.is_some() });
                    if let (Some(c), Some(state)) = (context.conversation(), verdict.state.clone()) {
                        c.prepare(&query, state);
                    }
                    let verdict = once(verdict, asked_again);
                    ruled = Some((query.clone(), verdict.clone()));
                    // Words still on their way to ASR: whatever arrives next acts on the ruling.
                    let quiet = !*io.unsent.borrow() && seg_rx.is_empty();
                    if let Some(phrase) = verdict.repair {
                        if quiet {
                            ask_again(&io, &query, phrase);
                            (ruled, filled, ended, nudge_at, asked_again) = (None, None, false, None, true);
                        }
                    } else if verdict.complete {
                        asked_again = false;
                        if quiet {
                            (ended, nudge_at) = (false, None);
                            fire(GatePath::Fast);
                        }
                    } else {
                        asked_again = false;
                        info!(target: "scribe", %query, "⏳ system 1: not finished — waiting for more");
                        let phrase = verdict.filler.filter(|f| quiet && !f.trim().is_empty() && filled.as_deref() != Some(&query));
                        wait_for_more(&io, &mut filled, &mut nudge_at, &mut after_filler, &query, phrase, go_on_after);
                    }
                }
                Ok((query, Err(e))) => {
                    ctx.events.emit(SessionEvent::TurnJudgeFailed(format!("{e:#}")));
                    if ended && slot_is(&query) {
                        ended = false;
                        fire(GatePath::Slow); // no ruling: the silence decides
                    }
                }
                // Cancelled by new words: if the silence already ran out for them, they
                // are judged now (nothing else would, and the call would sit in silence).
                Err(e) if e.is_cancelled() => {
                    if judging.is_empty() && ended {
                        if let Some(q) = pending().filter(|q| q.chars().count() >= judged_at) {
                            judge_now(&mut judging, q);
                        }
                    }
                }
                Err(e) => warn!(target: "scribe", "turn judge task failed: {e}"),
            },

            seg = seg_rx.recv() => {
                let Some(Speech { pcm, end_of_turn, filler, checked }) = seg else { break };
                // What the filler bank learns from: the cut it checked.
                let clip = checked.unwrap_or_else(|| pcm.clone());
                // A filler the bank matched over the agent: it goes on talking,
                // and what was said is kept in the conversation — once the words
                // confirm it was a filler.
                let mut heard = None;
                if let Some(m) = filler {
                    let said = stt.transcribe(&pcm).await.ok().flatten().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    let known = match (&said, &io.fillers) {
                        (Some(s), Some(bank)) => bank.confirm(&m, &clip, s).await.unwrap_or_else(|e| {
                            warn!(target: "scribe", "filler check failed: {e:#}");
                            true
                        }),
                        _ => true, // no words: nothing to correct
                    };
                    if known {
                        let said = said.unwrap_or(m.text);
                        info!(target: "scribe", %said, "🫧 filler kept in the conversation");
                        // Said when the sound began.
                        let dur = std::time::Duration::from_secs_f64(pcm.len() as f64 / spec.input_sample_rate_hz.max(1) as f64);
                        let at = tokio::time::Instant::now().checked_sub(dur).unwrap_or_else(tokio::time::Instant::now);
                        aside(&ctx, &io, said, at);
                        continue;
                    }
                    // Words, not a filler: pause now, and system 1 decides as for any sound over the agent.
                    warn!(target: "scribe", said = said.as_deref().unwrap_or(""), matched = %m.text, "🫧 sounded like a filler, but the words are not — pausing");
                    if ctx.halt.hold() {
                        ctx.events.emit(SessionEvent::PlaybackHeld);
                    }
                    heard = Some(Ok(said));
                }
                if !pcm.is_empty() {
                    let _busy = hb.busy();
                    let result = match heard {
                        Some(said) => said,
                        None => {
                            ctx.events.emit(SessionEvent::AsrBusy(true));
                            let result = stt.transcribe(&pcm).await;
                            ctx.events.emit(SessionEvent::AsrBusy(false));
                            result
                        }
                    };

                    // Paused mid-answer: system 1 says whether to go on with it.
                    if let (true, Ok(said)) = (ctx.halt.is_held(), &result) {
                        let said = said.as_deref().unwrap_or("").trim().to_string();
                        let (verdict, phrase) = go_on(&ctx, &io, &context, &said).await;
                        let at = ctx.halt.held_at().unwrap_or_else(tokio::time::Instant::now);
                        if verdict.goes_on() {
                            if ctx.halt.release() {
                                info!(target: "scribe", %said, "▶️ system 1: continue the paused answer");
                            }
                            if !said.is_empty() {
                                if matches!(verdict, Resume::Filler(_)) {
                                    learn_filler(&io, &clip, &said, phrase);
                                }
                                aside(&ctx, &io, said, at); // not a new query, but it was said
                            }
                            if end_of_turn {
                                fire(GatePath::Slow);
                            }
                            continue; // not a new query
                        }
                        confirm("system 1: new answer");
                    }

                    match result {
                        Ok(Some(text)) if !text.trim().is_empty() => {
                            confirm("words");
                            // New words: earlier rulings are moot.
                            judging.abort_all();
                            (ended, nudge_at, after_filler) = (false, None, false);
                            let text = text.trim().to_string();
                            info!(target: "scribe", %text, "🗣️→🔤");
                            ctx.events.emit(SessionEvent::UserTranscript(text.clone()));
                            // Judged once the silence timer has run out (below), not per segment.
                            let (_, new_turn) = merge(&io.slot, text);
                            if new_turn {
                                (ruled, filled) = (None, None);
                            }
                        }
                        Ok(_) => {
                            let ms = pcm.len() as u64 * 1000 / spec.input_sample_rate_hz.max(1) as u64;
                            info!(target: "scribe", ms, "🤷 STT heard nothing in this segment");
                            ctx.events.emit(SessionEvent::TranscriptEmpty);
                            if ctx.halt.release() {
                                info!(target: "scribe", "no words in the sound over the agent — it goes on");
                            } else if !end_of_turn {
                                ctx.events.emit(SessionEvent::Warn(format!("STT heard nothing in {ms} ms of speech")));
                            }
                        }
                        Err(e) => {
                            confirm("STT failed");
                            ctx.turn_failed(&format!("{} (STT: {e:#})", Trouble::Hearing.phrase()));
                            let _ = io.phrases.try_send(Trouble::Hearing.phrase().to_string());
                        }
                    }
                }
                if end_of_turn {
                    match pending() {
                        // Too short to judge, or no judge: the silence decides.
                        Some(query) if judge.armed() && query.chars().count() >= judged_at => {
                            ended = true;
                            match &ruled {
                                Some((q, v)) if *q == query && v.repair.is_some() => {
                                    ask_again(&io, &query, v.repair.clone().unwrap_or_default());
                                    (ruled, filled, ended, nudge_at, asked_again) = (None, None, false, None, true);
                                }
                                Some((q, v)) if *q == query && v.complete => {
                                    ended = false;
                                    fire(GatePath::Slow);
                                }
                                Some((q, _)) if *q == query => {
                                    // Still not finished: the filler (once), then wait for more.
                                    let phrase = judge.fillers().first().cloned().filter(|_| filled.as_deref() != Some(&query));
                                    wait_for_more(&io, &mut filled, &mut nudge_at, &mut after_filler, &query, phrase, go_on_after);
                                }
                                // The ruling is on its way (or was cut short by words that turned out empty).
                                _ if judging.is_empty() => judge_now(&mut judging, query),
                                _ => {}
                            }
                        }
                        _ => fire(GatePath::Slow),
                    }
                }
            }
        }
    }
    info!(target: "scribe", "🔇 Scribe stopped");
}

/// Should the paused answer go on, given what the user said during the pause?
/// System 1 decides from the conversation, the answer's heard / unspoken
/// parts and the user's fillers (which one it was: its id); without a
/// verdict, only a sound without words lets it go on.
async fn go_on(ctx: &Ctx, io: &ScribeIo, context: &ContextEngine, said: &str) -> (Resume, Option<u64>) {
    // No system 1 to ask: go on over a sound without words, never learning it.
    let fallback = if said.is_empty() { Resume::Continue } else { Resume::Answer };
    let ledger = io.on_air.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let (Some(ledger), Some(cut)) = (ledger, ctx.halt.held_at()) else { return (fallback, None) };
    let (heard, unspoken) = ledger.split_at(cut);
    let history = context.history().await;
    let phrases = match &io.fillers {
        Some(bank) => bank.phrases().await.unwrap_or_default(),
        None => Vec::new(),
    };
    let names: Vec<String> = phrases.iter().map(|(_, text)| text.clone()).collect();
    match io.check.resume(&history, &heard, &unspoken, said, &names).await {
        Some(verdict) => {
            let phrase = match verdict {
                Resume::Filler(Some(i)) => phrases.get(i).map(|(id, _)| *id),
                _ => None,
            };
            let filler = phrase.and_then(|id| phrases.iter().find(|(p, _)| *p == id)).map(|(_, t)| t.as_str()).unwrap_or("");
            info!(target: "scribe", %said, ?verdict, filler, "🧭 system 1 on the paused answer");
            (verdict, phrase)
        }
        None => (fallback, None),
    }
}

/// The user said `said` at `at` over the answer, which went on: the
/// conversation splits after what had been heard by then (the history, and
/// the transcript by the event) — when that is exactly known; otherwise the
/// aside goes after the answer, and the event keeps when it was said.
/// Counted now: later resumes move the timings.
fn aside(ctx: &Ctx, io: &ScribeIo, said: String, at: tokio::time::Instant) {
    let ledger = io.on_air.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let heard = ledger.filter(|l| l.exact_at(at)).map(|l| l.split_at(at).0);
    let words = heard.as_ref().map_or(usize::MAX, |h| h.split_whitespace().count());
    let ago_ms = at.elapsed().as_millis() as u64;
    ctx.events.emit(SessionEvent::Aside { said: said.clone(), heard, ago_ms });
    let _ = io.asides.send(Aside { said, heard: words });
}

/// A filler system 1 named (`phrase`, or a new one) the answer went on over:
/// the bank learns the sound.
fn learn_filler(io: &ScribeIo, pcm: &[f32], said: &str, phrase: Option<u64>) {
    let Some(bank) = io.fillers.clone() else { return };
    let (pcm, said) = (pcm.to_vec(), said.to_string());
    tokio::spawn(async move {
        if let Err(e) = bank.learn(&pcm, &said, phrase).await {
            warn!(target: "scribe", %said, "could not learn the filler: {e:#}");
        }
    });
}

/// How often a filler still playing is checked (the dead air after it counts from its end).
const FILLER_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// A turn ruled not finished: say `phrase` (a filler) now — it cannot be cut
/// — and check for dead air after it (or, without a filler, after `go_on`).
fn wait_for_more(io: &ScribeIo, filled: &mut Option<String>, nudge_at: &mut Option<tokio::time::Instant>, after_filler: &mut bool, query: &str, phrase: Option<String>, go_on: std::time::Duration) {
    let now = tokio::time::Instant::now();
    match phrase {
        Some(p) => {
            filler(&io.phrases, p);
            *filled = Some(query.to_string());
            (*nudge_at, *after_filler) = (Some(now + 2 * FILLER_POLL), true); // once it has begun playing
        }
        None => (*nudge_at, *after_filler) = (Some(now + go_on), false),
    }
}

/// The words made no sense: drop them (they are not a query) and ask the
/// user to say it again.
fn ask_again(io: &ScribeIo, query: &str, phrase: String) {
    io.slot.lock().unwrap_or_else(|p| p.into_inner()).take();
    info!(target: "scribe", %query, %phrase, "🤔 system 1: that made no sense — asking again");
    filler(&io.phrases, phrase);
}

/// A repair is asked once in a row: unclear words right after one go to the
/// LLM as they are (a complete turn), since the STT may keep mishearing them.
fn once(mut verdict: TurnVerdict, asked_again: bool) -> TurnVerdict {
    if asked_again && verdict.repair.take().is_some() {
        info!(target: "scribe", "🤔 unclear again — passing it to the LLM anyway");
        verdict.complete = true;
    }
    verdict
}

/// Hand a phrase to the Oracle, which says it as a turn of its own (the user
/// can cut it like any speech) and keeps it out of the conversation. Dropped
/// if one is already waiting (a filler is never worth waiting for).
fn filler(phrases: &mpsc::Sender<String>, phrase: String) {
    let _ = phrases.try_send(phrase);
}

/// Append `text` to the pending query (same turn) or start a new one.
/// Returns the merged query and whether it started a new turn.
pub fn merge(slot: &QuerySlot, text: String) -> (String, bool) {
    let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
    let (merged, new_turn) = match slot.take() {
        Some(prev) => (format!("{prev} {text}"), false),
        None => (text, true),
    };
    *slot = Some(merged.clone());
    (merged, new_turn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Spec;
    use crate::context::ContextConfig;
    use crate::events::Events;
    use crate::interrupt::Halt;
    use crate::stages::shared;
    use crate::traits::{ChatPrompt, EchoLlm, SpeechDecoder, TurnJudge};
    use async_trait::async_trait;
    use std::time::Duration;

    struct Fixed(Option<&'static str>);
    #[async_trait]
    impl SpeechDecoder for Fixed {
        async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
            Ok(self.0.map(str::to_string))
        }
    }

    /// Words for the first segment, nothing after (the trailing silence).
    struct Once(std::sync::Mutex<Option<&'static str>>);
    #[async_trait]
    impl SpeechDecoder for Once {
        async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
            Ok(self.0.lock().unwrap().take().map(str::to_string))
        }
    }

    /// [`Done`], but slow: the silence timeout arrives before the ruling.
    struct SlowDone;
    #[async_trait]
    impl TurnJudge for SlowDone {
        async fn judge(&self, h: &ChatPrompt, said: &str) -> anyhow::Result<TurnVerdict> {
            tokio::time::sleep(Duration::from_millis(60)).await;
            Done.judge(h, said).await
        }
    }

    /// Complete once the query mentions "done"; otherwise backchannels.
    /// "blah" is mumbling.
    struct Done;
    #[async_trait]
    impl TurnJudge for Done {
        async fn judge(&self, _: &ChatPrompt, said: &str) -> anyhow::Result<TurnVerdict> {
            let (complete, garbled) = (said.contains("done"), said.contains("blah"));
            Ok(TurnVerdict {
                state: None,
                complete,
                filler: (!complete && !garbled).then(|| "Mm-hmm.".into()),
                repair: garbled.then(|| "Sorry?".into()),
                nudge: (!complete).then(|| "Are you there?".into()),
            })
        }
    }

    struct Run {
        slot: QuerySlot,
        fired: bool,
        /// The turn ended unfinished: the LLM is to ask the user to go on.
        unfinished: bool,
        filler: Option<String>,
        /// Every phrase queued for speech (fillers, nudges, repairs).
        said: Vec<String>,
    }

    /// Feed `segments` (`true` = end of turn) and report what happened.
    async fn run(asr: impl SpeechDecoder, segments: &[bool], judge: Option<Arc<dyn TurnJudge>>) -> Run {
        run_with(Spec::default(), asr, segments, judge, Duration::from_millis(200)).await
    }

    /// [`run`] with `spec`, watching `watch` for the brain to wake.
    async fn run_with(spec: Spec, asr: impl SpeechDecoder, segments: &[bool], judge: Option<Arc<dyn TurnJudge>>, watch: Duration) -> Run {
        let spec = Arc::new(spec);
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        let (seg_tx, seg_rx) = mpsc::unbounded_channel();
        let (text_tx, mut text_rx) = mpsc::channel::<String>(8);
        let brain = Arc::new(Notify::new());
        let io = ScribeIo {
            seg_rx: shared(seg_rx),
            slot: Arc::default(),
            unfinished: Arc::default(),
            unsent: watch::channel(false).1,
            brain: brain.clone(),
            phrases: text_tx,
            asides: mpsc::unbounded_channel().0,
            fillers: None,
            on_air: Arc::default(),
            check: Arc::new(crate::resilience::Check::new(None)),
        };
        let (slot, unfinished) = (io.slot.clone(), io.unfinished.clone());
        let stt = Arc::new(Stt::new(vec![Arc::new(asr)], &spec, events));
        let context = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, Judge::new(judge), context));
        for &end_of_turn in segments {
            seg_tx.send(Speech { pcm: vec![0.1; 160], end_of_turn, filler: None, checked: None }).unwrap();
        }
        let fired = tokio::time::timeout(watch, brain.notified()).await.is_ok();
        let mut said = Vec::new();
        while let Ok(Some(p)) = tokio::time::timeout(Duration::from_millis(50), text_rx.recv()).await {
            said.push(p);
        }
        ctx.halt.decommission();
        h.await.unwrap();
        Run { slot, fired, unfinished: unfinished.load(std::sync::atomic::Ordering::SeqCst), filler: said.first().cloned(), said }
    }

    #[tokio::test]
    async fn segments_merge_and_the_silence_timeout_ends_the_turn() {
        let r = run(Fixed(Some("word")), &[false, false, true], None).await;
        assert_eq!(r.slot.lock().unwrap().as_deref(), Some("word word word"));
        assert!(r.fired, "end-of-turn marker must wake the brain");
    }

    #[tokio::test]
    async fn a_pause_alone_does_not_end_the_turn() {
        let r = run(Fixed(Some("word")), &[false], None).await;
        assert!(!r.fired);
    }

    #[tokio::test]
    async fn silence_without_words_wakes_nobody() {
        let r = run(Fixed(None), &[true], None).await;
        assert!(r.slot.lock().unwrap().is_none());
        assert!(!r.fired);
    }

    #[tokio::test]
    async fn a_pause_is_not_judged_only_the_timeout_is() {
        let r = run(Fixed(Some("I am done")), &[false], Some(Arc::new(Done))).await;
        assert!(!r.fired && r.said.is_empty(), "no ruling before the silence timer runs out");
    }

    #[tokio::test]
    async fn a_complete_ruling_at_the_timeout_ends_the_turn() {
        let r = run(Fixed(Some("I am done")), &[false, true], Some(Arc::new(Done))).await;
        assert!(r.fired, "fast path");
        assert_eq!(r.filler, None, "no filler once the turn is over");
    }

    #[tokio::test]
    async fn an_incomplete_ruling_says_its_filler_at_once_and_waits() {
        let r = run_with(Spec::default(), Fixed(Some("I want to")), &[false, true], Some(Arc::new(Done)), Duration::from_millis(60)).await;
        assert!(!r.fired);
        assert_eq!(r.said, ["Mm-hmm."], "the filler without waiting for more quiet");
    }

    #[tokio::test]
    async fn the_silence_does_not_end_a_turn_the_judge_calls_unfinished() {
        // "I want to", then silence: the ruling (late) says not complete.
        let r = run(Once(Some("I want to").into()), &[false, true], Some(Arc::new(SlowDone))).await;
        assert!(!r.fired, "a half sentence must wait for more words");
        assert_eq!(r.filler.as_deref(), Some("Mm-hmm."));
    }

    #[tokio::test]
    async fn the_silence_waits_for_a_complete_ruling_then_answers() {
        // The ruling arrives after the end-of-turn marker: it must not be dropped.
        let r = run(Once(Some("I am done").into()), &[false, true], Some(Arc::new(SlowDone))).await;
        assert!(r.fired);
        assert_eq!(r.filler, None);
    }

    #[tokio::test]
    async fn more_words_after_the_silence_are_judged_when_the_earlier_ruling_is_cancelled() {
        // "Yes." and its ruling on the way, then "Now is fine.", which cancels that ruling.
        let r = run(Fixed(Some("I am done")), &[true, true], Some(Arc::new(SlowDone))).await;
        assert!(r.fired, "no dead air: judged again");
    }

    #[tokio::test]
    async fn words_arriving_with_the_silence_are_judged_too() {
        // The only segment is already the end of the turn.
        let r = run(Once(Some("I was thinking").into()), &[true], Some(Arc::new(Done))).await;
        assert!(!r.fired, "judged, and not complete");
        assert_eq!(r.filler.as_deref(), Some("Mm-hmm."));
    }

    #[tokio::test]
    async fn mumbling_is_dropped_and_the_user_asked_to_repeat() {
        let r = run(Once(Some("blah gah").into()), &[true], Some(Arc::new(Done))).await;
        assert!(!r.fired, "mumbling is never answered");
        assert_eq!(r.said, ["Sorry?"]);
        assert!(r.slot.lock().unwrap().is_none(), "the mumbled words are dropped");
    }

    #[test]
    fn a_repair_is_asked_once_in_a_row() {
        let unclear = TurnVerdict { complete: false, repair: Some("Sorry?".into()), ..TurnVerdict::default() };
        assert_eq!(once(unclear.clone(), false), unclear, "first time: ask again");
        let passed = once(unclear, true);
        assert!(passed.complete && passed.repair.is_none(), "right after a repair: on to the LLM");
    }

    #[tokio::test]
    async fn dead_air_after_the_filler_has_the_llm_ask_the_user_to_go_on() {
        let spec = Spec { nudge_after_ms: 100, ..Spec::default() };
        let quiet = run_with(spec.clone(), Once(Some("I want to").into()), &[false, true], Some(Arc::new(Done)), Duration::from_millis(600)).await;
        assert!(quiet.fired && quiet.unfinished, "the turn ends, marked unfinished");
        assert_eq!(quiet.said, ["Mm-hmm."], "no canned nudge: the LLM asks");
        assert_eq!(quiet.slot.lock().unwrap().as_deref(), Some("I want to"), "the half sentence goes to the LLM as it is");
        let soon = run_with(spec, Once(Some("I want to").into()), &[false, true], Some(Arc::new(Done)), Duration::from_millis(150)).await;
        assert!(!soon.fired, "not before the dead air has passed");
    }

    /// A false start gives its query back while the judge rules on the words
    /// said over it: the ruling is stale, so the merged query is judged again
    /// (it used to sit unjudged until the user spoke again).
    #[tokio::test]
    async fn a_query_restored_under_a_ruling_is_judged_again() {
        let spec = Arc::new(Spec::default());
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        let (seg_tx, seg_rx) = mpsc::unbounded_channel();
        let brain = Arc::new(Notify::new());
        let io = ScribeIo {
            seg_rx: shared(seg_rx),
            slot: Arc::default(),
            unfinished: Arc::default(),
            unsent: watch::channel(false).1,
            brain: brain.clone(),
            phrases: mpsc::channel(8).0,
            asides: mpsc::unbounded_channel().0,
            fillers: None,
            on_air: Arc::default(),
            check: Arc::new(crate::resilience::Check::new(None)),
        };
        let slot = io.slot.clone();
        let stt = Arc::new(Stt::new(vec![Arc::new(Fixed(Some("tell me what you need, done")))], &spec, events));
        let context = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, Judge::new(Some(Arc::new(SlowDone))), context));
        seg_tx.send(Speech { pcm: vec![0.1; 160], end_of_turn: true, filler: None, checked: None }).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await; // transcribed, the ruling on its way
        {
            let mut q = slot.lock().unwrap();
            *q = Some(format!("I am your maker. {}", q.take().unwrap())); // the Oracle restores the false start
        }
        assert!(tokio::time::timeout(Duration::from_millis(500), brain.notified()).await.is_ok(), "the merged query ends the turn");
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn a_matched_filler_is_kept_in_the_conversation_not_asked() {
        let spec = Arc::new(Spec::default());
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        ctx.halt.begin_turn();
        let (seg_tx, seg_rx) = mpsc::unbounded_channel();
        let (aside_tx, mut aside_rx) = mpsc::unbounded_channel();
        let io = ScribeIo {
            seg_rx: shared(seg_rx),
            slot: Arc::default(),
            unfinished: Arc::default(),
            unsent: watch::channel(false).1,
            brain: Arc::new(Notify::new()),
            phrases: mpsc::channel(8).0,
            asides: aside_tx,
            fillers: None,
            on_air: Arc::default(),
            check: Arc::new(crate::resilience::Check::new(None)),
        };
        let slot = io.slot.clone();
        let stt = Arc::new(Stt::new(vec![Arc::new(Fixed(Some("okay")))], &spec, events));
        let context = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, Judge::new(None), context));
        seg_tx.send(Speech { pcm: vec![0.1; 160], end_of_turn: false, filler: Some(crate::traits::FillerMatch { id: 1, text: "Okay.".into(), score: 0.8 }), checked: None }).unwrap();
        let said = tokio::time::timeout(Duration::from_millis(500), aside_rx.recv()).await.unwrap().unwrap();
        assert_eq!(said.said, "okay", "what was said is kept, as an aside");
        assert!(slot.lock().unwrap().is_none(), "never a new query");
        assert!(ctx.halt.is_turn_active() && !ctx.halt.is_held(), "the agent goes on");
        ctx.halt.decommission();
        h.await.unwrap();
    }

    /// A bank whose every match turns out, by its words, to be no filler.
    struct NoFiller;
    #[async_trait::async_trait]
    impl FillerBank for NoFiller {
        async fn matches(&self, _: &[f32]) -> anyhow::Result<Option<crate::traits::FillerMatch>> {
            Ok(None)
        }
        async fn phrases(&self) -> anyhow::Result<Vec<(u64, String)>> {
            Ok(vec![(1, "okay".into())])
        }
        async fn learn(&self, _: &[f32], _: &str, _: Option<u64>) -> anyhow::Result<()> {
            Ok(())
        }
        async fn confirm(&self, _: &crate::traits::FillerMatch, _: &[f32], _: &str) -> anyhow::Result<bool> {
            Ok(false)
        }
    }

    #[tokio::test]
    async fn a_match_whose_words_are_no_filler_is_a_barge_in_after_all() {
        let spec = Arc::new(Spec::default());
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        ctx.halt.begin_turn();
        let (seg_tx, seg_rx) = mpsc::unbounded_channel();
        let (aside_tx, mut aside_rx) = mpsc::unbounded_channel();
        let io = ScribeIo {
            seg_rx: shared(seg_rx),
            slot: Arc::default(),
            unfinished: Arc::default(),
            unsent: watch::channel(false).1,
            brain: Arc::new(Notify::new()),
            phrases: mpsc::channel(8).0,
            asides: aside_tx,
            fillers: Some(Arc::new(NoFiller)),
            on_air: Arc::default(),
            check: Arc::new(crate::resilience::Check::new(None)),
        };
        let slot = io.slot.clone();
        let stt = Arc::new(Stt::new(vec![Arc::new(Fixed(Some("what time is it")))], &spec, events));
        let context = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, Judge::new(None), context));
        seg_tx.send(Speech { pcm: vec![0.1; 160], end_of_turn: false, filler: Some(crate::traits::FillerMatch { id: 1, text: "Okay.".into(), score: 0.8 }), checked: None }).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(aside_rx.try_recv().is_err(), "not kept as a filler");
        assert!(!ctx.halt.is_turn_active(), "words over the agent, no system 1 to say go on: a barge-in");
        assert_eq!(slot.lock().unwrap().as_deref(), Some("what time is it"), "and the next query");
        ctx.halt.decommission();
        h.await.unwrap();
    }
}
