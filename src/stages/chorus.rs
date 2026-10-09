//! # Stage 8 — `chorus` — speech synthesis
//!
//! **CHORUS — Character-to-Harmonic Output & Resynthesis Unit-System.**
//! Python's `speech_synthesizer_loop`: take the current turn, synthesise its
//! sentences in order, resample to the output rate and queue them for
//! playback. A barge-in (epoch change) abandons the turn immediately.
//!
//! A reply is voiced **live** when the TTS has a live mode: one session for
//! the whole reply, each sentence sent the moment it is generated, one
//! continuous audio stream back — no wait between sentences. If the live
//! session does not open or fails, what it did not voice goes **one request
//! per sentence**: short sentences that pile up while a synthesis call is in
//! flight are coalesced (up to `tts_max_segment_chars`) into one request —
//! fewer calls, smoother prosody, clause boundaries preserved.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::audio::{level, Chunker, Clause, Piece, Resampler};
use crate::control::{PipeRx, PipeTx};
use crate::events::SessionEvent;
use crate::resilience::{ReadyLive, Speech, Tts};
use crate::stages::ledger::Ledger;
use crate::stages::oracle::{Body, Turn};
use crate::stages::{Ctx, Heartbeat, Shared, Trouble};
use crate::traits::{audio_tags, Voiced, Word};

/// One synthesized sentence — or one streamed piece of it — on its way to the speaker.
pub struct Segment {
    pub text: String,
    /// A later piece of the sentence before it (its `text` is empty — or, in
    /// a live reply, the sentences sent since the piece before).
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
    /// The reply arrives token by token (a voice that takes text so), not
    /// sentence by sentence.
    pub tokens: bool,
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
            _ = ctx.halt.interrupted(run) => {
                info!(target: "chorus", "⚡ turn abandoned"); // a live session closed with it: the TTS reopens one
            }
            _ = synth_turn(&ctx, &hb, &tts, run, &mut turn, &io.seg_tx, &mut resamplers, io.tokens) => {}
        }
    }
    info!(target: "chorus", "🔇 Chorus stopped");
}

#[allow(clippy::too_many_arguments)]
async fn synth_turn(
    ctx: &Ctx,
    hb: &Heartbeat,
    tts: &Arc<Tts>,
    run: u64,
    turn: &mut Turn,
    seg_tx: &PipeTx<Segment>,
    resamplers: &mut HashMap<u32, Resampler>,
    tokens: bool,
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
                Err(e) => {
                    warn!(target: "chorus", phrase = %text, "phrase not voiced: {e:#}");
                    vocal_cord(ctx, tts, run, &turn.ledger, seg_tx, resamplers, &e).await;
                }
            }
            return;
        }
    };
    let ledger = turn.ledger.clone();
    let mut idx = 0usize;
    let rest = match live_reply(ctx, hb, tts, run, sentences, seg_tx, &ledger, &mut idx, tokens).await {
        Live::Done => return,
        Live::Rest(rest) => rest,
    };
    // One request per sentence from here; tokens are put back into sentences first.
    let mut clause = tokens.then(|| Clause::new(ctx.spec.str_accumulator_min_len, ctx.spec.str_accumulator_max_len));
    let mut queue: VecDeque<String> = VecDeque::new();
    for item in rest {
        take(&mut queue, &mut clause, item, max_chars);
    }
    let mut open = true;
    loop {
        if queue.is_empty() {
            if !open {
                return;
            }
            match sentences.recv().await {
                Some(s) => take(&mut queue, &mut clause, s, max_chars),
                None => {
                    open = false;
                    if let Some(tail) = clause.as_mut().and_then(Clause::flush) {
                        coalesce(&mut queue, tail, max_chars);
                    }
                }
            }
        }
        while let Ok(s) = sentences.try_recv() {
            take(&mut queue, &mut clause, s, max_chars);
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
                    if !piece.pcm.is_empty() && !queue_piece(seg_tx, run, &ledger, if pieces > 0 { "" } else { &text }, pieces > 0, piece.pcm, piece.words).await {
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
                        if !queue_piece(seg_tx, run, &ledger, if pieces > 0 { "" } else { &text }, pieces > 0, pcm, words).await {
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
            ctx.events.emit(SessionEvent::TtsSynthesized { sentence_idx: idx, samples, cached, ago_ms: 0 });
        }
        match result {
            // The sentence stays in the ledger as unspoken — never silently lost.
            Ok(()) if pieces == 0 => ctx.events.emit(SessionEvent::Warn(format!("TTS returned no audio for: \"{text}\""))),
            Ok(()) => {}
            Err(e) => {
                warn!(target: "chorus", "TTS failed: {e:#}");
                // The rest of the reply would fail the same way: say so, and stop.
                vocal_cord(ctx, tts, run, &ledger, seg_tx, resamplers, &e).await;
                return;
            }
        }
    }
}

/// `text` as it joins what was sent (`all`): a sentence after a space; a
/// token as written — plus a space after a sentence's end.
fn spaced(all: &str, text: &str, tokens: bool) -> String {
    let after_sentence = all.trim_end().ends_with(['.', '!', '?']) && !all.ends_with(char::is_whitespace);
    match tokens {
        true if after_sentence && !text.starts_with(char::is_whitespace) => format!(" {text}"),
        true => text.to_string(),
        false if all.is_empty() => text.trim().to_string(),
        false => format!(" {}", text.trim()),
    }
}

/// Queue one item for the one-request-per-sentence path: tokens (`clause`)
/// are put back into sentences first.
fn take(queue: &mut VecDeque<String>, clause: &mut Option<Clause>, item: String, max_chars: usize) {
    match clause {
        Some(c) => c.push(&item).into_iter().for_each(|s| coalesce(queue, s, max_chars)),
        None => coalesce(queue, item, max_chars),
    }
}

/// How a live reply went.
enum Live {
    /// Voiced in full (or playback is gone).
    Done,
    /// No live session, or it failed: the sentences it did not voice, for
    /// the one-request-per-sentence path (the rest are still in the channel).
    Rest(VecDeque<String>),
}

/// A kept-open live voice says no "done" for a flushed reply: the reply's
/// audio is taken as complete once this long has passed since its last
/// flush (the voice's start-up time with room to spare)…
const LIVE_END_AFTER_FLUSH: Duration = Duration::from_millis(1_500);
/// …and its audio has been quiet this long.
const LIVE_END_QUIET: Duration = Duration::from_millis(600);

/// Voice the turn over the **kept** live TTS session: each piece is sent as
/// it arrives (tokens at once, flushed where the text accumulator cuts;
/// sentences flushed one by one), and the audio streams to playback as one
/// sentence of the ledger whose text grows (no word timings). The session is
/// not closed at the end: once the reply's audio is complete it goes back to
/// the TTS for the next reply. A barge-in drops it mid-reply (which closes
/// it); the chorus loop then opens a new one.
#[allow(clippy::too_many_arguments)]
async fn live_reply(ctx: &Ctx, hb: &Heartbeat, tts: &Arc<Tts>, run: u64, sentences: &mut mpsc::Receiver<String>, seg_tx: &PipeTx<Segment>, ledger: &Arc<Ledger>, idx: &mut usize, tokens: bool) -> Live {
    // The kept session (checked — reopened if it closed) while the LLM writes its first words.
    let (live, first) = tokio::join!(tts.take_live(), sentences.recv());
    let Some(first) = first else {
        if let Some(live) = live {
            tts.give_back(live).await; // nothing to say: kept for the next reply
        }
        return Live::Done;
    };
    let Some(ReadyLive { session, rate, mut rx }) = live else { return Live::Rest([first].into()) };
    ledger.set_live();
    let _busy = hb.busy();
    let out_rate = ctx.spec.output_sample_rate_hz;
    let mut resampler = match (rate != out_rate).then(|| Resampler::new(rate, out_rate)).transpose() {
        Ok(r) => r,
        Err(e) => {
            ctx.events.emit(SessionEvent::Error(format!("TTS resample: {e:#}")));
            return Live::Rest([first].into());
        }
    };
    let mut session = session;
    let (mut unsent, mut sent) = (VecDeque::from([first]), Vec::<String>::new());
    let (mut fresh, mut started, mut samples, mut open) = (String::new(), false, 0usize, true);
    // Everything sent so far (for spacing), and what was sent since the last flush.
    let (mut all, mut unflushed) = (String::new(), String::new());
    // Tokens go on at once; the text accumulator says where to flush (the
    // voice buffers on its side). Sentences (not tokens) are flushed one by one.
    let mut chunker = Chunker::new(ctx.spec.str_accumulator_min_len, ctx.spec.str_accumulator_max_len);
    let mut failure: Option<anyhow::Error> = None;
    // When the reply's last flush went out, and when its audio last arrived.
    let mut ended: Option<tokio::time::Instant> = None;
    let mut last_audio = tokio::time::Instant::now();
    let mut closed = false;
    loop {
        while let Some(text) = unsent.pop_front() {
            if !tokens && audio_tags(&text).0.trim().is_empty() {
                continue; // a sentence of only tags: nothing to say
            }
            let piece = spaced(&all, &text, tokens);
            let parts = if tokens { chunker.push(&piece) } else { vec![Piece::Text(piece.clone()), Piece::Cut] };
            let mut sent_ok = Ok(());
            for part in parts {
                sent_ok = match part {
                    Piece::Text(t) => {
                        if tokens && unflushed.is_empty() && !t.trim().is_empty() {
                            ctx.events.emit(SessionEvent::TtsTextStarted { sentence_idx: *idx + 1 });
                        }
                        unflushed.push_str(&t);
                        session.say(&t).await
                    }
                    Piece::Cut => session.flush().await.map(|()| {
                        *idx += 1;
                        ctx.events.emit(SessionEvent::TtsActive { sentence_idx: *idx, chars: unflushed.trim().chars().count() });
                        unflushed.clear();
                    }),
                };
                if sent_ok.is_err() {
                    break;
                }
            }
            if let Err(e) = sent_ok {
                unsent.push_front(text);
                failure = Some(e);
                break;
            }
            all.push_str(&piece);
            fresh.push_str(&piece);
            sent.push(text);
        }
        if failure.is_some() {
            break;
        }
        if !open && unsent.is_empty() && ended.is_none() {
            // The reply's last words: flushed (the session stays open).
            if let Some(Piece::Cut) = chunker.finish() {
                if let Err(e) = session.flush().await {
                    failure = Some(e);
                    break;
                }
                *idx += 1;
                ctx.events.emit(SessionEvent::TtsActive { sentence_idx: *idx, chars: unflushed.trim().chars().count() });
                unflushed.clear();
            }
            ended = Some(tokio::time::Instant::now());
        }
        let done_at = ended.map(|e| (e + LIVE_END_AFTER_FLUSH).max(last_audio + LIVE_END_QUIET));
        tokio::select! {
            s = sentences.recv(), if open => match s {
                Some(s) => unsent.push_back(s),
                None => open = false,
            },
            piece = rx.recv() => match piece {
                Some(Voiced { pcm, .. }) => {
                    last_audio = tokio::time::Instant::now();
                    samples += pcm.len();
                    let pcm = match resampler.as_mut() {
                        Some(r) => {
                            let mut out = Vec::new();
                            if let Err(e) = r.process_chunk(&pcm, &mut out) {
                                ctx.events.emit(SessionEvent::Error(format!("TTS resample: {e:#}")));
                            }
                            out
                        }
                        None => pcm,
                    };
                    if pcm.is_empty() {
                        continue;
                    }
                    let text = std::mem::take(&mut fresh);
                    if !queue_piece(seg_tx, run, ledger, &text, started, pcm, Vec::new()).await {
                        return Live::Done; // Echo is gone
                    }
                    started = true;
                }
                None => {
                    closed = true; // the provider closed the connection
                    break;
                }
            },
            () = sleep_until(done_at), if done_at.is_some() => break, // the reply's audio is complete
        }
    }
    if failure.is_none() && !open && unsent.is_empty() && (ended.is_some() || started) {
        if samples > 0 {
            ctx.events.emit(SessionEvent::TtsSynthesized { sentence_idx: *idx, samples, cached: false, ago_ms: last_audio.elapsed().as_millis() as u64 });
        }
        if !closed {
            session.reply_done();
            tts.give_back(ReadyLive { session, rate, rx }).await; // kept open for the next reply
        }
        return Live::Done;
    }
    let why = failure.unwrap_or_else(|| anyhow::anyhow!("the live voice connection closed before the reply was voiced"));
    warn!(target: "chorus", "live TTS failed — voicing the rest sentence by sentence: {why:#}");
    ctx.events.emit(SessionEvent::Warn(format!("live TTS failed, voicing sentence by sentence: {why:#}")));
    // Nothing played: every sentence goes again. Something played: only the
    // unsent ones.
    // ponytail: sentences sent but cut off mid-stream are not re-voiced; track per-sentence audio if a provider marks boundaries.
    if !started {
        unsent = sent.into_iter().chain(unsent).collect();
    }
    Live::Rest(unsent)
}

async fn sleep_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The TTS failed (`err`): log it and say "There is something wrong with my
/// vocal cord." from the phrase cache (no TTS call) when it was voiced.
async fn vocal_cord(ctx: &Ctx, tts: &Tts, run: u64, ledger: &Arc<Ledger>, seg_tx: &PipeTx<Segment>, resamplers: &mut HashMap<u32, Resampler>, err: &anyhow::Error) {
    let phrase = Trouble::VocalCord.phrase();
    ctx.events.emit(SessionEvent::Error(format!("{phrase} (TTS: {err:#})")));
    let Some(speech) = tts.cached(phrase) else { return };
    if let Ok(mut pcm) = resample(resamplers, &speech.pcm, speech.rate, ctx.spec.output_sample_rate_hz) {
        level(&mut pcm, PHRASE_DBFS, PHRASE_MAX_GAIN_DB);
        queue_piece(seg_tx, run, ledger, phrase, false, pcm, speech.words).await;
    }
}

/// Hand one piece of a sentence to playback with `text` (see
/// [`Segment::text`]). `false` if Echo is gone.
async fn queue_piece(seg_tx: &PipeTx<Segment>, run: u64, ledger: &Arc<Ledger>, text: &str, cont: bool, pcm: Vec<f32>, words: Vec<Word>) -> bool {
    ledger.queued();
    seg_tx.send_in(run, Segment { text: text.to_string(), cont, pcm, words, ledger: ledger.clone() }).await.is_ok()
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
