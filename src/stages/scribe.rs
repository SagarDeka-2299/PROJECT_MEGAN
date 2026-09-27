//! # Stage 3+4 — `scribe` — ASR, turn judge, end-of-turn routing
//!
//! **SCRIBE — Speech-to-Character Recognition & Inference Back-End.** Python's
//! `transcriber_loop`: transcribe each speech segment and merge it into the
//! single-slot user query (`Queue(maxsize=1)`): while the Oracle has not taken
//! the query yet, new segments append to it; once taken, a new query starts.
//!
//! The turn ends — and the brain is woken — on **either** of two triggers
//! (no AND gate):
//!
//! - **silence timeout** (slow path) — Pulse marks the last segment
//!   `end_of_turn`; being FIFO, every earlier segment is transcribed by then;
//! - **turn judge** (fast path) — after each transcript the judge (system 1)
//!   rules on the whole query so far, reading the conversation from the
//!   context engine. *Complete* → the brain starts now. *Not complete* → its
//!   filler phrase (if any) goes to the text queue like any other phrase; the
//!   TTS phrase cache plays a repeat without a synthesis call.
//!
//! A ruling counts only if nothing newer was said meanwhile — a stale verdict
//! must never end a turn the user is still adding to.

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::context::ContextEngine;
use crate::events::{GatePath, SessionEvent};
use crate::resilience::{Judge, Stt};
use crate::stages::ledger::Ledger;
use crate::stages::oracle::{Body, Turn};
use crate::stages::pulse::Speech;
use crate::stages::{Ctx, Heartbeat, Shared};
use crate::traits::TurnVerdict;

/// The shared single-slot user query.
pub type QuerySlot = Arc<Mutex<Option<String>>>;

pub struct ScribeIo {
    pub seg_rx: Shared<mpsc::Receiver<Speech>>,
    pub slot: QuerySlot,
    /// Pulse: the user said more than ASR has been sent.
    pub unsent: watch::Receiver<bool>,
    /// Wakes the Oracle: the turn is over.
    pub brain: Arc<Notify>,
    /// The text queue to TTS (fillers go in as one-phrase turns).
    pub text: mpsc::Sender<Turn>,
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

    info!(target: "scribe", judge = judge.armed(), "✍️ Scribe online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            Some(done) = judging.join_next() => match done {
                Ok((query, Ok(verdict))) => {
                    if !slot_is(&query) || *io.unsent.borrow() || !seg_rx.is_empty() {
                        continue; // the user said more since: stale
                    }
                    ctx.events.emit(SessionEvent::TurnJudged { complete: verdict.complete, filler: verdict.filler.clone() });
                    if verdict.complete {
                        fire(GatePath::Fast);
                    } else if let Some(f) = verdict.filler.filter(|f| !f.trim().is_empty()) {
                        filler(&ctx, &io.text, f);
                    }
                }
                Ok((_, Err(e))) => ctx.events.emit(SessionEvent::TurnJudgeFailed(format!("{e:#}"))),
                Err(e) if e.is_cancelled() => {}
                Err(e) => warn!(target: "scribe", "turn judge task failed: {e}"),
            },

            seg = seg_rx.recv() => {
                let Some(Speech { pcm, end_of_turn }) = seg else { break };
                // New speech: earlier rulings are moot.
                judging.abort_all();
                if !pcm.is_empty() {
                    let _busy = hb.busy();
                    ctx.events.emit(SessionEvent::AsrBusy(true));
                    let result = stt.transcribe(&pcm).await;
                    ctx.events.emit(SessionEvent::AsrBusy(false));

                    match result {
                        Ok(Some(text)) if !text.trim().is_empty() => {
                            let text = text.trim().to_string();
                            info!(target: "scribe", %text, "🗣️→🔤");
                            ctx.events.emit(SessionEvent::UserTranscript(text.clone()));
                            let (query, _) = merge(&io.slot, text);
                            if !end_of_turn && judge.armed() && query.chars().count() >= spec.judge_min_chars {
                                let (judge, context) = (judge.clone(), context.clone());
                                judging.spawn(async move {
                                    let history = context.history().await;
                                    let verdict = judge.judge(&history, &query).await;
                                    (query, verdict)
                                });
                            }
                        }
                        Ok(_) => ctx.events.emit(SessionEvent::Warn(format!("STT heard nothing in {} samples", pcm.len()))),
                        Err(e) => ctx.turn_failed(&format!("STT: {e:#}")),
                    }
                }
                if end_of_turn {
                    fire(GatePath::Slow);
                }
            }
        }
    }
    info!(target: "scribe", "🔇 Scribe stopped");
}

/// Queue a filler phrase for speech. It is not part of any reply: a
/// throwaway ledger keeps it out of the conversation. Dropped if the text
/// queue is full (a filler is never worth waiting for).
fn filler(ctx: &Ctx, text: &mpsc::Sender<Turn>, phrase: String) {
    let (tx, rx) = mpsc::channel(1);
    let _ = tx.try_send(phrase);
    let turn = Turn { epoch: ctx.halt.epoch(), body: Body::Sentences(rx), ledger: Arc::new(Ledger::default()) };
    let _ = text.try_send(turn);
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

    /// Complete once the query mentions "done"; otherwise backchannels.
    struct Done;
    #[async_trait]
    impl TurnJudge for Done {
        async fn judge(&self, _: &ChatPrompt, said: &str) -> anyhow::Result<TurnVerdict> {
            let complete = said.contains("done");
            Ok(TurnVerdict { complete, filler: (!complete).then(|| "Mm-hmm.".into()) })
        }
    }

    struct Run {
        slot: QuerySlot,
        fired: bool,
        filler: Option<String>,
    }

    /// Feed `segments` (`true` = end of turn) and report what happened.
    async fn run(asr: Fixed, segments: &[bool], judge: Option<Arc<dyn TurnJudge>>) -> Run {
        let spec = Arc::new(Spec::default());
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        let (seg_tx, seg_rx) = mpsc::channel(8);
        let (text_tx, mut text_rx) = mpsc::channel::<Turn>(8);
        let brain = Arc::new(Notify::new());
        let io = ScribeIo {
            seg_rx: shared(seg_rx),
            slot: Arc::default(),
            unsent: watch::channel(false).1,
            brain: brain.clone(),
            text: text_tx,
        };
        let slot = io.slot.clone();
        let stt = Arc::new(Stt::new(vec![Arc::new(asr)], &spec, events));
        let context = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, Judge::new(judge, &spec), context));
        for &end_of_turn in segments {
            seg_tx.send(Speech { pcm: vec![0.1; 160], end_of_turn }).await.unwrap();
        }
        let fired = tokio::time::timeout(Duration::from_millis(200), brain.notified()).await.is_ok();
        let filler = match tokio::time::timeout(Duration::from_millis(50), text_rx.recv()).await.ok().flatten() {
            Some(mut turn) => match &mut turn.body {
                Body::Sentences(rx) => rx.recv().await,
                Body::Sound { .. } => None,
            },
            None => None,
        };
        ctx.halt.decommission();
        h.await.unwrap();
        Run { slot, fired, filler }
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
    async fn a_complete_ruling_ends_the_turn_without_the_timeout() {
        let r = run(Fixed(Some("I am done")), &[false], Some(Arc::new(Done))).await;
        assert!(r.fired, "fast path");
        assert_eq!(r.filler, None, "no filler once the turn is over");
    }

    #[tokio::test]
    async fn an_incomplete_ruling_plays_its_filler_and_waits() {
        let r = run(Fixed(Some("I want to")), &[false], Some(Arc::new(Done))).await;
        assert!(!r.fired);
        assert_eq!(r.filler.as_deref(), Some("Mm-hmm."));
    }
}
