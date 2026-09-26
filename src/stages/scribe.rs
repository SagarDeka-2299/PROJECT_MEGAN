//! # Stage 3+4 — `scribe` — ASR + turn judge
//!
//! **SCRIBE — Speech-to-Character Recognition & Inference Back-End.** Python's
//! `transcriber_loop`: transcribe each speech segment and merge it into the
//! single-slot user query (`Queue(maxsize=1)`): while the Oracle has not taken
//! the query yet, new segments append to it; once taken, a new query starts.
//!
//! After every transcript the **turn judge** (system 1) rules on the whole
//! query so far, reading the conversation from the context engine. A ruling
//! is published only if the query hasn't grown meanwhile — a stale verdict
//! must never end a turn the user is still adding to.

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::context::ContextEngine;
use crate::events::SessionEvent;
use crate::resilience::{Judge, Stt};
use crate::stages::{Ctx, Heartbeat, Shared};
use crate::traits::TurnVerdict;

/// The shared single-slot user query.
pub type QuerySlot = Arc<Mutex<Option<String>>>;

/// A verdict tied to the exact query it was made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judged {
    pub query: String,
    pub verdict: TurnVerdict,
}

/// Latest turn-judge ruling (`None` = no ruling for the current query).
pub type VerdictTx = Arc<watch::Sender<Option<Judged>>>;

pub struct ScribeIo {
    pub seg_rx: Shared<mpsc::Receiver<Vec<f32>>>,
    pub slot: QuerySlot,
    pub pending: Arc<watch::Sender<usize>>,
    pub verdict: VerdictTx,
}

pub async fn scribe_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: ScribeIo, stt: Arc<Stt>, judge: Judge, context: ContextEngine) {
    let spec = ctx.spec.clone();
    let mut seg_rx = io.seg_rx.lock().await;
    // After a restart the in-flight segment is gone: re-sync the pending count
    // with what is actually queued so the gate can't wedge.
    io.pending.send_replace(seg_rx.len());
    let mut judging: JoinSet<(String, anyhow::Result<TurnVerdict>)> = JoinSet::new();

    info!(target: "scribe", judge = judge.armed(), "✍️ Scribe online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            Some(done) = judging.join_next() => match done {
                Ok((query, Ok(verdict))) => {
                    let current = io.slot.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    if current.as_deref() == Some(query.as_str()) {
                        ctx.events.emit(SessionEvent::TurnJudged { complete: verdict.complete, filler: verdict.filler.clone() });
                        io.verdict.send_replace(Some(Judged { query, verdict }));
                    }
                }
                Ok((_, Err(e))) => ctx.events.emit(SessionEvent::Warn(format!("turn judge: {e:#}"))),
                Err(e) if e.is_cancelled() => {}
                Err(e) => warn!(target: "scribe", "turn judge task failed: {e}"),
            },

            seg = seg_rx.recv() => {
                let Some(seg) = seg else { break };
                let _busy = hb.busy();
                ctx.events.emit(SessionEvent::AsrBusy(true));
                // New speech: any earlier ruling no longer covers the query.
                io.verdict.send_replace(None);
                judging.abort_all();
                let result = stt.transcribe(&seg).await;
                ctx.events.emit(SessionEvent::AsrBusy(false));

                match result {
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        let text = text.trim().to_string();
                        info!(target: "scribe", %text, "🗣️→🔤");
                        ctx.events.emit(SessionEvent::UserTranscript(text.clone()));
                        let (query, _) = merge(&io.slot, text);
                        if judge.armed() && query.chars().count() >= spec.judge_min_chars {
                            let (judge, context) = (judge.clone(), context.clone());
                            judging.spawn(async move {
                                let history = context.history().await;
                                let verdict = judge.judge(&history, &query).await;
                                (query, verdict)
                            });
                        }
                    }
                    Ok(_) => ctx.events.emit(SessionEvent::Warn(format!("STT heard nothing in {} samples", seg.len()))),
                    Err(e) => ctx.turn_failed(&format!("STT: {e:#}")),
                }
                io.pending.send_modify(|n| *n = n.saturating_sub(1));
            }
        }
    }
    info!(target: "scribe", "🔇 Scribe stopped");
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

    /// Complete once the query mentions "done"; always offers a filler.
    struct Done;
    #[async_trait]
    impl TurnJudge for Done {
        async fn judge(&self, _: &ChatPrompt, said: &str) -> anyhow::Result<TurnVerdict> {
            Ok(TurnVerdict { complete: said.contains("done"), filler: Some("Okay.".into()) })
        }
    }

    struct Run {
        slot: QuerySlot,
        pending: usize,
        verdict: Option<Judged>,
    }

    async fn run(asr: Fixed, segments: usize, judge: Option<Arc<dyn TurnJudge>>) -> Run {
        let spec = Arc::new(Spec::default());
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        let (seg_tx, seg_rx) = mpsc::channel(8);
        let pending = Arc::new(watch::channel(0).0);
        let verdict: VerdictTx = Arc::new(watch::channel(None).0);
        let io = ScribeIo { seg_rx: shared(seg_rx), slot: Arc::default(), pending: pending.clone(), verdict: verdict.clone() };
        let slot = io.slot.clone();
        let stt = Arc::new(Stt::new(vec![Arc::new(asr)], &spec, events));
        let context = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, Judge::new(judge, &spec), context));
        for _ in 0..segments {
            pending.send_modify(|n| *n += 1);
            seg_tx.send(vec![0.1; 160]).await.unwrap();
        }
        let mut rx = pending.subscribe();
        tokio::time::timeout(Duration::from_secs(1), rx.wait_for(|n| *n == 0)).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await; // let the judge finish
        ctx.halt.decommission();
        h.await.unwrap();
        let (pending, verdict) = (*pending.borrow(), verdict.borrow().clone());
        Run { slot, pending, verdict }
    }

    #[tokio::test]
    async fn segments_of_one_turn_merge_losslessly() {
        let r = run(Fixed(Some("word")), 3, None).await;
        assert_eq!(r.slot.lock().unwrap().as_deref(), Some("word word word"));
        assert_eq!(r.pending, 0);
        assert_eq!(r.verdict, None, "no judge, no verdict");
    }

    #[tokio::test]
    async fn silent_segment_releases_the_gate_without_a_phantom_query() {
        let r = run(Fixed(None), 1, None).await;
        assert!(r.slot.lock().unwrap().is_none());
        assert_eq!(r.pending, 0);
    }

    #[tokio::test]
    async fn the_judge_rules_on_the_whole_merged_query() {
        let r = run(Fixed(Some("I am done")), 1, Some(Arc::new(Done))).await;
        let j = r.verdict.expect("a ruling");
        assert_eq!(j.query, "I am done");
        assert!(j.verdict.complete);
        assert_eq!(j.verdict.filler.as_deref(), Some("Okay."));
    }
}
