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

use crate::audio::{level, Resampler};
use crate::control::{PipeRx, PipeTx};
use crate::events::SessionEvent;
use crate::resilience::{Speech, Tts};
use crate::stages::ledger::Ledger;
use crate::stages::oracle::{Body, Turn};
use crate::stages::{Ctx, Heartbeat, Shared};
use crate::traits::Word;

/// One synthesized sentence — or one streamed piece of it — on its way to the speaker.
pub struct Segment {
    pub text: String,
    /// A later piece of the sentence before it (its `text` is empty).
    pub cont: bool,
    /// Mono f32 at `Spec::output_sample_rate_hz`.
    pub pcm: Vec<f32>,
    /// The sentence's word timings so far (empty: none reported).
    pub words: Vec<Word>,
    pub ledger: Arc<Ledger>,
}

/// Loudness a short phrase is brought up to (RMS), and the most it is
/// boosted: a TTS may render a hum like "Mm-hmm" far below its speech.
// ponytail: fixed target near this voice's speech level; measure the reply's level if voices vary.
const PHRASE_DBFS: f32 = -22.0;
const PHRASE_MAX_GAIN_DB: f32 = 30.0;

pub struct ChorusIo {
    pub turn_rx: Shared<PipeRx<Turn>>,
    pub seg_tx: PipeTx<Segment>,
}

pub async fn chorus_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: ChorusIo, tts: Arc<Tts>) {
    let mut turn_rx = io.turn_rx.lock().await;
    let mut resamplers: HashMap<u32, Resampler> = HashMap::new();
    info!(target: "chorus", "🎤 Chorus online");
    loop {
        // The pipe never hands out a turn a restart dropped.
        let turn = tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            t = turn_rx.recv() => match t { Some(t) => t, None => break },
        };
        let run = turn.run;
        let mut turn = turn.into_inner();
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,
            _ = ctx.halt.interrupted(run) => info!(target: "chorus", "⚡ turn abandoned"),
            _ = synth_turn(&ctx, &hb, &tts, run, &mut turn, &io.seg_tx, &mut resamplers) => {}
        }
    }
    info!(target: "chorus", "🔇 Chorus stopped");
}

async fn synth_turn(
    ctx: &Ctx,
    hb: &Heartbeat,
    tts: &Tts,
    run: u64,
    turn: &mut Turn,
    seg_tx: &PipeTx<Segment>,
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
                    turn.ledger.queued();
                    let _ = seg_tx.send_in(run, Segment { text: String::new(), cont: false, pcm, words: Vec::new(), ledger: turn.ledger.clone() }).await;
                }
                Ok(_) => {}
                Err(e) => ctx.events.emit(SessionEvent::Error(format!("inserted sound: {e:#}"))),
            }
            return;
        }
        Body::Phrase(text) => {
            let _busy = hb.busy();
            match tts.synthesize(text).await {
                Ok(speech) => match resample(resamplers, &speech.pcm, speech.rate, out_rate) {
                    Ok(mut pcm) if !pcm.is_empty() => {
                        level(&mut pcm, PHRASE_DBFS, PHRASE_MAX_GAIN_DB);
                        turn.ledger.queued();
                        let _ = seg_tx.send_in(run, Segment { text: text.clone(), cont: false, pcm, words: speech.words, ledger: turn.ledger.clone() }).await;
                    }
                    Ok(_) => {}
                    Err(e) => ctx.events.emit(SessionEvent::Error(format!("phrase resample: {e:#}"))),
                },
                Err(e) => warn!(target: "chorus", phrase = %text, "phrase not voiced: {e:#}"),
            }
            return;
        }
    };
    let ledger = turn.ledger.clone();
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

        // Stream: each piece plays as soon as it arrives. A piece at another
        // rate than the output is buffered and resampled with the whole
        // sentence (resampling tiny pieces separately would click at every
        // edge) — so set the TTS rate to the output rate.
        let _busy = hb.busy();
        let (tx, mut rx) = mpsc::channel::<Speech>(64);
        let synth = {
            let text = text.clone();
            async move {
                let r = tts.synthesize_stream(&text, &tx).await;
                drop(tx);
                r
            }
        };
        let play = async {
            let (mut samples, mut cached, mut pieces) = (0usize, false, 0usize);
            let mut other_rate: Option<(Vec<f32>, u32)> = None;
            let mut words = Vec::new(); // the latest timings, for the resampled sentence
            while let Some(piece) = rx.recv().await {
                (samples, cached) = (samples + piece.pcm.len(), cached || piece.cached);
                if piece.rate == out_rate {
                    if !piece.pcm.is_empty() && !queue_piece(seg_tx, run, &ledger, &text, pieces > 0, piece.pcm, piece.words).await {
                        return None;
                    }
                    pieces += 1;
                } else {
                    if !piece.words.is_empty() {
                        words = piece.words;
                    }
                    other_rate.get_or_insert_with(|| (Vec::new(), piece.rate)).0.extend_from_slice(&piece.pcm);
                }
            }
            if let Some((pcm, rate)) = other_rate {
                match resample(resamplers, &pcm, rate, out_rate) {
                    Ok(pcm) if !pcm.is_empty() => {
                        if !queue_piece(seg_tx, run, &ledger, &text, pieces > 0, pcm, words).await {
                            return None;
                        }
                        pieces += 1;
                    }
                    Ok(_) => {}
                    Err(e) => ctx.events.emit(SessionEvent::Error(format!("TTS resample: {e:#}"))),
                }
            }
            Some((samples, cached, pieces))
        };
        let (result, played) = tokio::join!(synth, play);
        let Some((samples, cached, pieces)) = played else { return }; // Echo is gone
        if samples > 0 {
            ctx.events.emit(SessionEvent::TtsSynthesized { sentence_idx: idx, samples, cached });
        }
        match result {
            // The sentence stays in the ledger as unspoken — never silently lost.
            Ok(()) if pieces == 0 => ctx.events.emit(SessionEvent::Warn(format!("TTS returned no audio for: \"{text}\""))),
            Ok(()) => {}
            Err(e) => {
                warn!(target: "chorus", "TTS failed: {e:#}");
                ctx.events.emit(SessionEvent::Error(format!("TTS: {e:#}")));
            }
        }
    }
}

/// Hand one piece of a sentence to playback (the first piece carries the
/// sentence's text). `false` if Echo is gone.
async fn queue_piece(seg_tx: &PipeTx<Segment>, run: u64, ledger: &Arc<Ledger>, text: &str, cont: bool, pcm: Vec<f32>, words: Vec<Word>) -> bool {
    ledger.queued();
    let text = if cont { String::new() } else { text.to_string() };
    seg_tx.send_in(run, Segment { text, cont, pcm, words, ledger: ledger.clone() }).await.is_ok()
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
