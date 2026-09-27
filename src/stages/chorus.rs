//! # Stage 8 — `chorus` — speech synthesis
//!
//! **CHORUS — Character-to-Harmonic Output & Resynthesis Unit-System.**
//! Python's `speech_synthesizer_loop`: take the current turn, synthesise its
//! sentences in order, resample to the output rate and queue them for
//! playback. A barge-in (epoch change) abandons the turn immediately.
//!
//! Short sentences that pile up while a synthesis call is in flight are
//! coalesced (up to `tts_max_segment_chars`) into one TTS request — fewer
//! calls, smoother prosody, clause boundaries preserved.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::audio::Resampler;
use crate::events::SessionEvent;
use crate::resilience::Tts;
use crate::stages::ledger::Ledger;
use crate::stages::oracle::{Body, Turn};
use crate::stages::{Ctx, Heartbeat, Shared};

/// One synthesized sentence on its way to the speaker.
pub struct Segment {
    pub epoch: u64,
    pub text: String,
    /// Mono f32 at `Spec::output_sample_rate_hz`.
    pub pcm: Vec<f32>,
    pub ledger: Arc<Ledger>,
}

pub struct ChorusIo {
    pub turn_rx: Shared<mpsc::Receiver<Turn>>,
    pub seg_tx: mpsc::Sender<Segment>,
}

pub async fn chorus_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: ChorusIo, tts: Arc<Tts>) {
    let mut turn_rx = io.turn_rx.lock().await;
    let mut resamplers: HashMap<u32, Resampler> = HashMap::new();
    info!(target: "chorus", "🎤 Chorus online");
    loop {
        let mut turn = tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            t = turn_rx.recv() => match t { Some(t) => t, None => break },
        };
        if turn.epoch != ctx.halt.epoch() {
            continue; // stale turn: dropping it marks synthesis finished
        }
        let epoch = turn.epoch;
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            _ = ctx.halt.interrupted(epoch) => info!(target: "chorus", "⚡ turn abandoned"),
            _ = synth_turn(&ctx, &hb, &tts, &mut turn, &io.seg_tx, &mut resamplers) => {}
        }
    }
    info!(target: "chorus", "🔇 Chorus stopped");
}

async fn synth_turn(
    ctx: &Ctx,
    hb: &Heartbeat,
    tts: &Tts,
    turn: &mut Turn,
    seg_tx: &mpsc::Sender<Segment>,
    resamplers: &mut HashMap<u32, Resampler>,
) {
    let max_chars = ctx.spec.tts_max_segment_chars;
    let out_rate = ctx.spec.output_sample_rate_hz;
    let sentences = match &mut turn.body {
        Body::Sentences(rx) => rx,
        Body::Sound { pcm, sample_rate } => {
            // Inserted audio: straight to playback, at the output rate.
            match resample(resamplers, pcm, *sample_rate, out_rate) {
                Ok(pcm) if !pcm.is_empty() => {
                    let _ = seg_tx.send(Segment { epoch: turn.epoch, text: String::new(), pcm, ledger: turn.ledger.clone() }).await;
                }
                Ok(_) => {}
                Err(e) => ctx.events.emit(SessionEvent::Error(format!("inserted sound: {e:#}"))),
            }
            return;
        }
    };
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut idx = 0usize;
    loop {
        if queue.is_empty() {
            match sentences.recv().await {
                Some(s) => coalesce(&mut queue, s, max_chars),
                None => return,
            }
        }
        while let Ok(s) = sentences.try_recv() {
            coalesce(&mut queue, s, max_chars);
        }
        let Some(text) = queue.pop_front() else { continue };
        idx += 1;
        ctx.events.emit(SessionEvent::TtsActive { sentence_idx: idx, chars: text.chars().count() });

        let pcm = {
            let _busy = hb.busy();
            match tts.synthesize(&text).await {
                Ok(speech) => {
                    ctx.events.emit(SessionEvent::TtsSynthesized { sentence_idx: idx, samples: speech.pcm.len(), cached: speech.cached });
                    resample(resamplers, &speech.pcm, speech.rate, out_rate)
                }
                Err(e) => Err(e),
            }
        };
        match pcm {
            Ok(pcm) if !pcm.is_empty() => {
                let seg = Segment { epoch: turn.epoch, text, pcm, ledger: turn.ledger.clone() };
                if seg_tx.send(seg).await.is_err() {
                    return;
                }
            }
            // The sentence stays in the ledger as unspoken — never silently lost.
            Ok(_) => ctx.events.emit(SessionEvent::Warn(format!("TTS returned no audio for: \"{text}\""))),
            Err(e) => {
                warn!(target: "chorus", "TTS failed: {e:#}");
                ctx.events.emit(SessionEvent::Error(format!("TTS: {e:#}")));
            }
        }
    }
}

fn resample(cache: &mut HashMap<u32, Resampler>, pcm: &[f32], from: u32, to: u32) -> anyhow::Result<Vec<f32>> {
    let r = match cache.entry(from) {
        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::hash_map::Entry::Vacant(e) => e.insert(Resampler::new(from, to)?),
    };
    r.process(pcm)
}

/// Append `seg`, merging into the last queued request while it still fits.
pub fn coalesce(queue: &mut VecDeque<String>, seg: String, max_chars: usize) {
    let seg = seg.trim();
    if seg.is_empty() {
        return;
    }
    match queue.back_mut() {
        Some(back) if back.len() + 1 + seg.len() <= max_chars => {
            back.push(' ');
            back.push_str(seg);
        }
        _ => queue.push_back(seg.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_merges_until_the_cap_and_skips_blanks() {
        let mut q = VecDeque::new();
        coalesce(&mut q, "  Hello. ".into(), 13);
        coalesce(&mut q, "World!".into(), 13);
        coalesce(&mut q, "   ".into(), 13);
        coalesce(&mut q, "Next.".into(), 13);
        assert_eq!(q, ["Hello. World!", "Next."]);
    }
}
