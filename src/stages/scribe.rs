//! # Stage 3+4 — `scribe` — ASR + text end-of-turn
//!
//! **SCRIBE — Speech-to-Character Recognition & Inference Back-End.** Python's
//! `transcriber_loop`: transcribe each speech segment and merge it into the
//! single-slot user query (`Queue(maxsize=1)`): while the Oracle has not taken
//! the query yet, new segments append to it; once taken, a new query starts.
//! Optionally runs the text end-of-turn detector on the rolling transcript.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::events::SessionEvent;
use crate::resilience::{Eou, Stt};
use crate::stages::{Ctx, Heartbeat, Shared};

/// The shared single-slot user query.
pub type QuerySlot = Arc<Mutex<Option<String>>>;

/// Turns of context for the text detector (livekit/turn-detector trains on 6).
const EOU_TURNS: usize = 6;

pub struct ScribeIo {
    pub seg_rx: Shared<mpsc::Receiver<Vec<f32>>>,
    pub slot: QuerySlot,
    pub pending: Arc<watch::Sender<usize>>,
    pub text_eou: Arc<watch::Sender<f32>>,
}

pub async fn scribe_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: ScribeIo, stt: Arc<Stt>, eou: Eou) {
    let spec = ctx.spec.clone();
    let mut seg_rx = io.seg_rx.lock().await;
    // After a restart the in-flight segment is gone: re-sync the pending count
    // with what is actually queued so the gate can't wedge.
    io.pending.send_replace(seg_rx.len());

    let threshold = eou.text.as_ref().map(|d| d.threshold(&spec.language));
    if let Some(threshold) = threshold {
        ctx.events.emit(SessionEvent::TextEouArmed { threshold });
    }
    let mut turns: VecDeque<String> = VecDeque::with_capacity(EOU_TURNS);
    let mut eou_task: JoinSet<anyhow::Result<f32>> = JoinSet::new();

    info!(target: "scribe", "✍️ Scribe online");
    loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            Some(done) = eou_task.join_next() => match done {
                Ok(Ok(prob)) => {
                    let _ = io.text_eou.send(prob);
                    ctx.events.emit(SessionEvent::TextEou { prob, threshold: threshold.unwrap_or(0.0) });
                }
                Ok(Err(e)) => ctx.events.emit(SessionEvent::Warn(format!("text EOU: {e:#}"))),
                Err(e) => warn!(target: "scribe", "text EOU task failed: {e}"),
            },

            seg = seg_rx.recv() => {
                let Some(seg) = seg else { break };
                let _busy = hb.busy();
                ctx.events.emit(SessionEvent::AsrBusy(true));
                let _ = io.text_eou.send(0.0);
                let result = stt.transcribe(&seg).await;
                ctx.events.emit(SessionEvent::AsrBusy(false));

                match result {
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        let text = text.trim().to_string();
                        info!(target: "scribe", %text, "🗣️→🔤");
                        ctx.events.emit(SessionEvent::UserTranscript(text.clone()));
                        let (query, new_turn) = merge(&io.slot, text);
                        if new_turn || turns.is_empty() {
                            if turns.len() == EOU_TURNS {
                                turns.pop_front();
                            }
                            turns.push_back(query.clone());
                        } else if let Some(last) = turns.back_mut() {
                            *last = query.clone();
                        }
                        let long_enough = query.chars().count() >= spec.text_eou_min_chars;
                        if eou.text.is_some() && long_enough && eou_task.is_empty() {
                            let (eou, ctx_turns, lang) = (eou.clone(), turns.iter().cloned().collect::<Vec<_>>(), spec.language.clone());
                            eou_task.spawn(async move { eou.text(&ctx_turns, &lang).await });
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
    use crate::events::Events;
    use crate::interrupt::Halt;
    use crate::stages::shared;
    use crate::traits::SpeechDecoder;
    use async_trait::async_trait;
    use std::time::Duration;

    struct Fixed(Option<&'static str>);
    #[async_trait]
    impl SpeechDecoder for Fixed {
        async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
            Ok(self.0.map(str::to_string))
        }
    }

    async fn run(asr: Fixed, segments: usize) -> (QuerySlot, usize) {
        let spec = Arc::new(Spec::default());
        let (events, _rx) = Events::channel(256);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events.clone());
        let (seg_tx, seg_rx) = mpsc::channel(8);
        let pending = Arc::new(watch::channel(0).0);
        let io = ScribeIo { seg_rx: shared(seg_rx), slot: Arc::default(), pending: pending.clone(), text_eou: Arc::new(watch::channel(0.0).0) };
        let slot = io.slot.clone();
        let stt = Arc::new(Stt::new(vec![Arc::new(asr)], &spec, events));
        let eou = Eou { audio: None, text: None, timeout: Duration::from_secs(1) };
        let h = tokio::spawn(scribe_loop(ctx.clone(), Arc::default(), io, stt, eou));
        for _ in 0..segments {
            pending.send_modify(|n| *n += 1);
            seg_tx.send(vec![0.1; 160]).await.unwrap();
        }
        let mut rx = pending.subscribe();
        tokio::time::timeout(Duration::from_secs(1), rx.wait_for(|n| *n == 0)).await.unwrap().unwrap();
        ctx.halt.decommission();
        h.await.unwrap();
        let left = *pending.borrow();
        (slot, left)
    }

    #[tokio::test]
    async fn segments_of_one_turn_merge_losslessly() {
        let (slot, pending) = run(Fixed(Some("word")), 3).await;
        assert_eq!(slot.lock().unwrap().as_deref(), Some("word word word"));
        assert_eq!(pending, 0);
    }

    #[tokio::test]
    async fn silent_segment_releases_the_gate_without_a_phantom_query() {
        let (slot, pending) = run(Fixed(None), 1).await;
        assert!(slot.lock().unwrap().is_none());
        assert_eq!(pending, 0);
    }
}
