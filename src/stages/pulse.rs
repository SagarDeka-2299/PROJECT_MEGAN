//! # Stage 1+2 — `pulse` — VAD, silence timer, barge-in
//!
//! **PULSE — Perceptual Utterance & Loudness Speech Estimator.** Python's
//! `speech_detector_loop`: classify each chunk, accumulate speech, and fire
//! barge-in the moment the user speaks over an active assistant turn.
//!
//! Speech reaches ASR in [`Speech`] segments:
//! - **pause flush** — after `pause_flush_ms` of silence the utterance so far
//!   goes to ASR (and so to the turn judge) *without* ending the turn; if the
//!   user keeps talking, the next segment merges into the same query;
//! - **silence timeout** — after `silence_timeout_ms` the turn is over: the
//!   rest goes out marked `end_of_turn` (empty if nothing is left). The queue is
//!   FIFO, so by the time Scribe sees the marker every earlier segment of the
//!   turn is transcribed — no counter needed;
//! - **forced flush** — an utterance longer than `asr_chunk_duration_ms`.
//!
//! Every sample that goes into a segment is also **fed** to STT the moment it
//! is captured, so a streaming backend transcribes while the user talks and a
//! segment only finalizes it; audio dropped from a segment is discarded.
//!
//! Segments are **padded**: speech starts with `speech_pad_before_ms` of the
//! audio before it (plus the VAD's reporting lag), and a pause flush waits for
//! at least `speech_pad_after_ms` of audio after it.
//!
//! Pulse works on what the VAD's [`filter`](crate::traits::VoiceActivation::filter)
//! returns, a piece at a time with its verdict (the voice gate's come a hop
//! at a time).
//!
//! `unsent` is `true` while the user has said something ASR hasn't been sent
//! yet — a turn-judge ruling made before that is already stale.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::audio::rms;
use crate::audio::wave::voiced_ms;
use crate::events::{Phase, SessionEvent};
use crate::resilience::{Stt, Vad};
use crate::stages::{Ctx, Heartbeat, Shared};
use crate::traits::{FillerBank, FillerMatch};

/// Consecutive VAD failures (~3 s at 30 ms frames) before the session gives up
/// rather than sit deaf.
const MAX_VAD_FAILURES: u32 = 100;

/// Margin over the longest filler before a sound over the agent counts as
/// longer than any (the same filler is not said at the same length twice).
const LONGER_THAN_FILLERS_MS: u32 = 200;

/// One piece of the user's utterance on its way to ASR.
#[derive(Debug)]
pub struct Speech {
    pub pcm: Vec<f32>,
    /// The silence timeout ended the turn with this segment.
    pub end_of_turn: bool,
    /// The filler bank matched this sound over the agent: it is kept in the
    /// conversation (once its words confirm it), never a new query.
    pub filler: Option<FillerMatch>,
    /// The clip of a sound over the agent the filler bank checked (or would
    /// have, had it not been longer than any filler): what the bank learns
    /// from, so it learns the same cut it matches.
    pub checked: Option<Vec<f32>>,
}

pub struct PulseIo {
    pub vad_rx: Shared<mpsc::UnboundedReceiver<Vec<f32>>>,
    pub seg_tx: mpsc::UnboundedSender<Speech>,
    pub unsent: Arc<watch::Sender<bool>>,
    /// The user's fillers: a short sound over the assistant that matches one
    /// keeps it talking.
    pub fillers: Option<Arc<dyn FillerBank>>,
}

pub async fn pulse_loop(ctx: Ctx, hb: Arc<Heartbeat>, io: PulseIo, vad: Arc<Vad>, stt: Arc<Stt>) {
    let spec = ctx.spec.clone();
    let mut vad_rx = io.vad_rx.lock().await;
    let silence = Duration::from_millis(spec.silence_timeout_ms);
    // A pause flush also waits for the trailing pad.
    let pause = Duration::from_millis(spec.pause_flush_ms.max(spec.speech_pad_after_ms));
    let max_samples = spec.asr_chunk_samples();
    // Audio from before speech starts, sent with it: the pad plus the VAD's lag.
    let preroll_max = ((spec.speech_pad_before_ms + vad.lag_ms() as u64) * spec.input_sample_rate_hz as u64 / 1000) as usize;
    let mut preroll: std::collections::VecDeque<f32> = std::collections::VecDeque::with_capacity(preroll_max + 1024);

    let mut speech: Vec<f32> = Vec::with_capacity(max_samples);
    let mut talking = false;
    // When the current pause began.
    let mut pause_since: Option<Instant> = None;
    let mut deadline: Option<Instant> = None;
    let mut vad_failures = 0u32;
    // Mic samples the VAD has returned so far: the audio time of what comes next.
    let mut heard: u64 = 0;
    let mut mic_started = false;
    // When the agent was last audible: speech the VAD reports up to its lag
    // later may have begun over the agent (and may be a filler).
    let mut audible_at: Option<Instant> = None;
    let over_grace = Duration::from_millis(u64::from(vad.lag_ms()) + 150);
    let ms_of = |samples: u64| samples * 1000 / u64::from(spec.input_sample_rate_hz.max(1));
    // A sound over the assistant being checked against the fillers before it
    // is paused: where it starts in `speech`.
    let mut probe: Option<usize> = None;
    let mut checked: Option<Vec<f32>> = None;

    info!(target: "pulse", "🎧 Pulse online");
    'run: loop {
        tokio::select! {
            biased;
            _ = ctx.halt.killed() => break,

            // Silence timeout → the turn is over.
            _ = sleep_until(deadline), if talking => {
                deadline = None;
                probe = None;
                talking = false;
                pause_since = None;
                // Only if the user's turn was still open: the judge may have
                // ended it already and the reply be under way.
                if ctx.events.current_phase() == Phase::HearingUser {
                    ctx.events.phase(Phase::Listening);
                }
                if !*io.unsent.borrow() && !speech.is_empty() {
                    speech.clear(); // only trailing silence since the last flush
                    stt.discard();
                }
                if !send(&io, &mut speech, true, &mut checked).await {
                    break;
                }
            }

            chunk = vad_rx.recv() => {
                let Some(chunk) = chunk else {
                    if *io.unsent.borrow() {
                        send(&io, &mut speech, true, &mut checked).await;
                    }
                    break;
                };
                let _busy = hb.busy();
                if !std::mem::replace(&mut mic_started, true) {
                    ctx.events.emit(SessionEvent::MicStarted);
                }
                // The audio Pulse works on, with the VAD's verdicts (the voice gate's a hop at a time).
                vad.assistant_speaking(ctx.halt.is_turn_active());
                if ctx.halt.is_audible() {
                    audible_at = Some(Instant::now());
                }
                let pieces = match vad.filter(&chunk).await {
                    Ok(v) => {
                        vad_failures = 0;
                        v
                    }
                    Err(e) => {
                        vad_failures += 1;
                        if vad_failures == 1 {
                            ctx.events.emit(SessionEvent::Warn(format!("VAD: {e:#}")));
                        }
                        if vad_failures >= MAX_VAD_FAILURES {
                            ctx.fatal(&format!("VAD failing continuously: {e:#}"));
                            break;
                        }
                        vec![(chunk, false)]
                    }
                };
                if let Some((levels, user, hop)) = vad.take_split() {
                    let end = heard + pieces.iter().map(|(c, _)| c.len() as u64).sum::<u64>();
                    ctx.events.emit(SessionEvent::VoicesSplit { levels, user, audio_ms: ms_of(end.saturating_sub(hop as u64)), hop_ms: ms_of(hop as u64) });
                }
                for (chunk, is_speech) in pieces {
                    ctx.events.emit(SessionEvent::VadFrame { is_speech, rms: rms(&chunk), audio_ms: ms_of(heard) });
                    heard += chunk.len() as u64;

                    if is_speech {
                        if !talking {
                            ctx.events.phase(Phase::HearingUser);
                        }
                        // Sound over the agent: with `resume_after_noise`, hold
                        // playback until Scribe hears whether it was words — unless,
                        // with a filler bank and the agent speaking, it may still
                        // turn out to be a filler.
                        if spec.resume_after_noise {
                            // Over the agent, or a new sound reported just after it went quiet.
                            let over_agent = ctx.halt.is_audible() || (!talking && audible_at.is_some_and(|t| t.elapsed() < over_grace));
                            if probe.is_none() && io.fillers.is_some() && over_agent && !ctx.halt.is_held() {
                                probe = Some(speech.len());
                            }
                            if probe.is_none() {
                                hold(&ctx);
                            }
                        } else if ctx.halt.barge_in() {
                            info!(target: "pulse", "⚡ barge-in");
                            ctx.events.emit(SessionEvent::BargeIn);
                            ctx.events.phase(Phase::HearingUser);
                        }
                        if !talking && !preroll.is_empty() {
                            let room = max_samples - speech.len();
                            let pre: Vec<f32> = preroll.drain(..).collect();
                            let pre = &pre[pre.len().saturating_sub(room)..];
                            speech.extend_from_slice(pre);
                            stt.feed(pre);
                        }
                        talking = true;
                        io.unsent.send_if_modified(|u| !std::mem::replace(u, true));
                        pause_since = None;
                        deadline = Some(Instant::now() + silence);
                        let room = max_samples - speech.len();
                        let take = &chunk[..chunk.len().min(room)];
                        speech.extend_from_slice(take);
                        stt.feed(take);
                        // Longer than any filler: no filler, pause at once.
                        if let (Some(from), Some(longest)) = (probe, io.fillers.as_ref().and_then(|b| b.longest_ms())) {
                            let ms = voiced_ms(&speech[from.min(speech.len())..], spec.input_sample_rate_hz);
                            if ms > longest + LONGER_THAN_FILLERS_MS {
                                probe = None;
                                checked = Some(speech[from.min(speech.len())..].to_vec());
                                info!(target: "pulse", ms, longest, "🫧 longer than any filler — not searched");
                                hold(&ctx);
                            }
                        }
                        if speech.len() >= max_samples {
                            // Forced flush of an over-long utterance: the turn goes on.
                            debug!(target: "pulse", "max segment length reached — forced flush");
                            if !send(&io, &mut speech, false, &mut checked).await {
                                break 'run;
                            }
                        }
                    } else if !talking {
                        if !speech.is_empty() {
                            speech.clear();
                            stt.discard();
                        }
                        preroll.extend(chunk.iter().copied());
                        let extra = preroll.len().saturating_sub(preroll_max);
                        preroll.drain(..extra);
                    } else {
                        // The sound over the agent ended: a filler keeps it talking.
                        // It began over the agent, so it is checked even if the
                        // answer played out meanwhile ("okay" at its very end).
                        if let Some(from) = probe.take() {
                            if !ctx.halt.is_held() {
                                let heard = &speech[from.min(speech.len())..];
                                let hit = match &io.fillers {
                                    Some(bank) => bank.matches(heard).await.unwrap_or_else(|e| {
                                        warn!(target: "pulse", "filler check failed: {e:#}");
                                        None
                                    }),
                                    None => None,
                                };
                                if let Some(m) = hit {
                                    info!(target: "pulse", text = %m.text, score = m.score, "🫧 a filler — the agent keeps talking");
                                    ctx.events.emit(SessionEvent::FillerHeard { text: m.text.clone(), score: m.score });
                                    // To Scribe: its words confirm it, and are kept in the conversation.
                                    let clip = heard.to_vec();
                                    let pcm = std::mem::take(&mut speech);
                                    io.unsent.send_if_modified(|u| std::mem::replace(u, false));
                                    if io.seg_tx.send(Speech { pcm, end_of_turn: false, filler: Some(m), checked: Some(clip) }).is_err() {
                                        break 'run;
                                    }
                                    (talking, deadline, pause_since) = (false, None, None);
                                    if ctx.events.current_phase() == Phase::HearingUser {
                                        ctx.events.phase(if ctx.halt.is_turn_active() { Phase::Speaking } else { Phase::Listening });
                                    }
                                    continue;
                                }
                                checked = Some(heard.to_vec());
                                hold(&ctx);
                            }
                        }
                        // Pauses inside an utterance stay in the segment (ASR needs
                        // them to separate words), as in the reference assistant.
                        let room = max_samples - speech.len();
                        let take = &chunk[..chunk.len().min(room)];
                        speech.extend_from_slice(take);
                        stt.feed(take);
                        let since = *pause_since.get_or_insert_with(Instant::now);
                        if *io.unsent.borrow() && since.elapsed() >= pause {
                            debug!(target: "pulse", "pause flush to ASR");
                            if !send(&io, &mut speech, false, &mut checked).await {
                                break 'run;
                            }
                        }
                    }
                }

                if let Some(d) = deadline {
                    let remaining_ms = d.saturating_duration_since(Instant::now()).as_millis() as u64;
                    ctx.events.emit(SessionEvent::SilenceCountdown { remaining_ms });
                }
            }
        }
    }
    info!(target: "pulse", "🔇 Pulse stopped");
}

/// Pause the agent's playback for the sound over it (Scribe decides what it was).
fn hold(ctx: &Ctx) {
    if ctx.halt.hold() {
        info!(target: "pulse", "⏸ sound over the agent — holding playback");
        ctx.events.emit(SessionEvent::PlaybackHeld);
        ctx.events.phase(Phase::HearingUser);
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// Hand the accumulated speech to ASR (an end-of-turn marker goes even when
/// empty). `false` if ASR is gone.
async fn send(io: &PulseIo, speech: &mut Vec<f32>, end_of_turn: bool, checked: &mut Option<Vec<f32>>) -> bool {
    if speech.is_empty() && !end_of_turn {
        return true;
    }
    let pcm = std::mem::replace(speech, Vec::with_capacity(speech.capacity()));
    if !pcm.is_empty() {
        debug!(target: "pulse", samples = pcm.len(), end_of_turn, "🎤 segment → STT");
    }
    // Cleared before the send, so a ruling made on this segment is never stale.
    io.unsent.send_if_modified(|u| std::mem::replace(u, false));
    io.seg_tx.send(Speech { pcm, end_of_turn, filler: None, checked: checked.take() }).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Spec;
    use crate::events::Events;
    use crate::interrupt::Halt;
    use crate::stages::shared;
    use crate::traits::EnergyVad;

    type Rig = (Ctx, mpsc::UnboundedSender<Vec<f32>>, mpsc::UnboundedReceiver<Speech>, PulseIo, Arc<Vad>);

    fn rig(spec: Spec) -> Rig {
        let spec = Arc::new(spec);
        let (events, _rx) = Events::channel(1024);
        let ctx = Ctx::new(spec.clone(), Arc::new(Halt::new()), events);
        let (vad_tx, vad_rx) = mpsc::unbounded_channel();
        let (seg_tx, seg_rx) = mpsc::unbounded_channel();
        let io = PulseIo { vad_rx: shared(vad_rx), seg_tx, unsent: Arc::new(watch::channel(false).0), fillers: None };
        let vad = Arc::new(Vad::new(Arc::new(EnergyVad::default())));
        (ctx, vad_tx, seg_rx, io, vad)
    }

    /// Records what it is fed, like a streaming STT backend would hear it.
    #[derive(Default)]
    struct Heard(std::sync::Mutex<Vec<f32>>);

    #[async_trait::async_trait]
    impl crate::traits::SpeechDecoder for Heard {
        async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn feed(&self, pcm: &[f32]) {
            self.0.lock().unwrap().extend_from_slice(pcm);
        }
    }

    fn stt(ctx: &Ctx, heard: Arc<Heard>) -> Arc<Stt> {
        Arc::new(Stt::new(vec![heard], &ctx.spec, ctx.events.clone()))
    }

    async fn next(seg_rx: &mut mpsc::UnboundedReceiver<Speech>) -> Speech {
        tokio::time::timeout(Duration::from_millis(500), seg_rx.recv()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn stt_is_fed_each_frame_as_captured_exactly_what_the_segment_holds() {
        let spec = Spec { asr_chunk_duration_ms: 100, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let heard = Arc::new(Heard::default());
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, heard.clone())));
        vad_tx.send(vec![0.3; 480]).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(heard.0.lock().unwrap().len(), 480, "fed on capture, before any segment is cut");
        for _ in 0..5 {
            vad_tx.send(vec![0.3; 480]).unwrap();
        }
        let seg = next(&mut seg_rx).await;
        assert_eq!(heard.0.lock().unwrap()[..seg.pcm.len()], seg.pcm[..]);
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn forced_flush_does_not_end_the_turn() {
        let spec = Spec { asr_chunk_duration_ms: 100, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        for _ in 0..6 {
            vad_tx.send(vec![0.3; 480]).unwrap();
        }
        let seg = next(&mut seg_rx).await;
        assert_eq!(seg.pcm.len(), 1_600);
        assert!(!seg.end_of_turn, "forced flush must not end the turn");
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn silence_timeout_sends_the_rest_as_end_of_turn() {
        let spec = Spec { silence_timeout_ms: 50, pause_flush_ms: 40, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        vad_tx.send(vec![0.3; 480]).unwrap();
        vad_tx.send(vec![0.0; 480]).unwrap();
        let seg = next(&mut seg_rx).await;
        assert_eq!(seg.pcm.len(), 960);
        assert!(seg.end_of_turn);
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn a_late_silence_timeout_leaves_the_reply_phase_alone() {
        let spec = Spec { silence_timeout_ms: 50, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        vad_tx.send(vec![0.3; 480]).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        ctx.events.phase(Phase::Thinking); // the judge ended the turn first
        assert!(next(&mut seg_rx).await.end_of_turn);
        assert_eq!(ctx.events.current_phase(), Phase::Thinking);
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn speech_during_active_turn_fires_barge_in_once() {
        let (ctx, vad_tx, _seg_rx, io, vad) = rig(Spec { resume_after_noise: false, ..Spec::default() });
        ctx.halt.begin_turn();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        for _ in 0..3 {
            vad_tx.send(vec![0.3; 480]).unwrap();
        }
        tokio::time::timeout(Duration::from_millis(500), ctx.halt.interrupted(0)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(ctx.halt.epoch(), 1);
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn sound_during_active_turn_only_holds_playback_by_default() {
        let (ctx, vad_tx, _seg_rx, io, vad) = rig(Spec::default());
        ctx.halt.begin_turn();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        for _ in 0..3 {
            vad_tx.send(vec![0.3; 480]).unwrap();
        }
        tokio::time::timeout(Duration::from_millis(500), ctx.halt.held()).await.unwrap();
        assert_eq!(ctx.halt.epoch(), 0, "held, not cancelled: the verdict is Scribe's");
        assert!(ctx.halt.is_turn_active());
        ctx.halt.decommission();
        h.await.unwrap();
    }

    /// A filler bank that says yes (or no) to every sound.
    struct Bank(bool);

    #[async_trait::async_trait]
    impl crate::traits::FillerBank for Bank {
        async fn matches(&self, _: &[f32]) -> anyhow::Result<Option<FillerMatch>> {
            Ok(self.0.then(|| FillerMatch { id: 1, text: "okay".into(), score: 0.9 }))
        }
        async fn phrases(&self) -> anyhow::Result<Vec<(u64, String)>> {
            Ok(vec![(1, "okay".into())])
        }
        async fn learn(&self, _: &[f32], _: &str, _: Option<u64>) -> anyhow::Result<()> {
            Ok(())
        }
        async fn confirm(&self, _: &FillerMatch, _: &[f32], _: &str) -> anyhow::Result<bool> {
            Ok(true)
        }
        fn longest_ms(&self) -> Option<u32> {
            Some(400)
        }
    }

    /// A sound of `sound` 30 ms frames over an active turn (`speaking`: its
    /// audio is playing), then quiet.
    async fn over_the_agent(bank: bool, sound: usize) -> (Ctx, mpsc::UnboundedReceiver<Speech>) {
        over(bank, sound, true).await
    }

    async fn over(bank: bool, sound: usize, speaking: bool) -> (Ctx, mpsc::UnboundedReceiver<Speech>) {
        let (ctx, vad_tx, seg_rx, mut io, vad) = rig(Spec { pause_flush_ms: 60, speech_pad_after_ms: 0, silence_timeout_ms: 2_000, ..Spec::default() });
        io.fillers = Some(Arc::new(Bank(bank)));
        ctx.halt.begin_turn();
        if speaking {
            ctx.halt.audible();
        }
        tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        for _ in 0..sound {
            vad_tx.send(vec![0.3; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        for _ in 0..10 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        (ctx, seg_rx)
    }

    #[tokio::test]
    async fn a_filler_over_the_agent_keeps_it_talking() {
        let (ctx, mut seg_rx) = over_the_agent(true, 5).await;
        assert!(!ctx.halt.is_held() && ctx.halt.is_turn_active(), "a filler neither pauses nor cuts the agent");
        let seg = seg_rx.try_recv().expect("the filler goes to Scribe, to be kept in the conversation");
        assert!(seg.filler.is_some() && !seg.pcm.is_empty() && !seg.end_of_turn, "…marked a filler, never a new query");
        ctx.halt.decommission();
    }

    #[tokio::test]
    async fn a_filler_begun_over_the_agent_counts_even_if_its_answer_ends_first() {
        // "Okay" at the very end of an answer: the answer plays out before the word does.
        let (ctx, vad_tx, mut seg_rx, mut io, vad) = rig(Spec { pause_flush_ms: 60, speech_pad_after_ms: 0, silence_timeout_ms: 2_000, ..Spec::default() });
        io.fillers = Some(Arc::new(Bank(true)));
        ctx.halt.begin_turn();
        ctx.halt.audible();
        tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        for i in 0..5 {
            if i == 3 {
                ctx.halt.end_turn(); // the answer played out mid-word
            }
            vad_tx.send(vec![0.3; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        for _ in 0..10 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let seg = seg_rx.try_recv().expect("the sound goes to Scribe");
        assert!(seg.filler.is_some() && !seg.end_of_turn, "still a filler (kept in the conversation), not a new query");
        assert_ne!(ctx.events.current_phase(), Phase::Speaking, "the answer is over: not back to speaking");
        ctx.halt.decommission();
    }

    #[tokio::test]
    async fn a_filler_the_vad_reports_just_after_the_answer_still_counts() {
        // The VAD decides late: the answer is over when the "okay" is reported.
        let (ctx, vad_tx, mut seg_rx, mut io, vad) = rig(Spec { pause_flush_ms: 60, speech_pad_after_ms: 0, silence_timeout_ms: 2_000, ..Spec::default() });
        io.fillers = Some(Arc::new(Bank(true)));
        ctx.halt.begin_turn();
        ctx.halt.audible();
        tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        vad_tx.send(vec![0.0; 480]).unwrap(); // quiet while the answer plays
        tokio::time::sleep(Duration::from_millis(30)).await;
        ctx.halt.end_turn();
        for _ in 0..4 {
            vad_tx.send(vec![0.3; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        for _ in 0..10 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let seg = seg_rx.try_recv().expect("the sound goes to Scribe");
        assert!(seg.filler.is_some() && !seg.end_of_turn, "a filler, not a new query");
        ctx.halt.decommission();
    }

    #[tokio::test]
    async fn a_sound_longer_than_any_filler_pauses_the_agent_unsearched() {
        let (ctx, _seg_rx) = over_the_agent(true, 25).await; // 750 ms > the longest 400 ms + margin
        assert!(ctx.halt.is_held(), "longer than any filler: held, though the bank would say yes");
        ctx.halt.decommission();
    }

    #[tokio::test]
    async fn fillers_are_searched_only_while_the_agent_speaks() {
        let (ctx, mut seg_rx) = over(true, 5, false).await; // its turn began, no audio yet
        assert!(ctx.halt.is_held(), "the agent still thinking: the sound is no filler over it");
        assert!(seg_rx.try_recv().map_or(true, |s| s.filler.is_none()));
        ctx.halt.decommission();
    }

    #[tokio::test]
    async fn a_sound_that_is_no_filler_pauses_the_agent_when_it_ends() {
        let (ctx, mut seg_rx) = over_the_agent(false, 5).await;
        assert!(ctx.halt.is_held(), "no filler: held for Scribe's verdict, as before");
        let seg = seg_rx.try_recv().expect("the sound goes to Scribe");
        assert_eq!(seg.checked.map(|c| c.len()), Some(5 * 480), "with the exact clip the bank checked, to learn from");
        ctx.halt.decommission();
    }

    #[tokio::test]
    async fn a_short_pause_sends_speech_to_asr_without_ending_the_turn() {
        let spec = Spec { pause_flush_ms: 40, speech_pad_after_ms: 0, silence_timeout_ms: 2_000, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let unsent = io.unsent.subscribe();
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        vad_tx.send(vec![0.3; 480]).unwrap();
        for _ in 0..4 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let seg = next(&mut seg_rx).await;
        assert!(seg.pcm.len() >= 960, "speech (and the pause so far) went to ASR");
        assert!(!seg.end_of_turn, "a pause flush must not end the turn");
        assert!(!*unsent.borrow());
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn speech_goes_to_stt_with_the_audio_just_before_it() {
        // 60 ms of pre-roll = two 30 ms frames at 16 kHz.
        let spec = Spec { speech_pad_before_ms: 60, speech_pad_after_ms: 0, pause_flush_ms: 40, silence_timeout_ms: 2_000, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let heard = Arc::new(Heard::default());
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, heard.clone())));
        for level in [0.001, 0.002, 0.003] {
            vad_tx.send(vec![level; 480]).unwrap(); // quiet: below the energy VAD
        }
        vad_tx.send(vec![0.3; 480]).unwrap();
        for _ in 0..4 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let seg = next(&mut seg_rx).await;
        assert_eq!(&seg.pcm[..480], &[0.002; 480][..], "the oldest quiet frame fell out of the 60 ms pad");
        assert_eq!(&seg.pcm[480..960], &[0.003; 480][..]);
        assert_eq!(seg.pcm[960], 0.3, "then the speech");
        assert_eq!(heard.0.lock().unwrap()[..960], seg.pcm[..960], "STT was fed the pad too");
        ctx.halt.decommission();
        h.await.unwrap();
    }

    /// A gate that keeps only the user: here, halves the mic (the "other
    /// voice") and calls loud audio speech.
    struct Halving;

    #[async_trait::async_trait]
    impl crate::traits::VoiceActivation for Halving {
        async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool> {
            Ok(chunk[0] > 0.1)
        }
        async fn filter(&self, chunk: &[f32]) -> anyhow::Result<Vec<(Vec<f32>, bool)>> {
            Ok(vec![(chunk.iter().map(|v| v / 2.0).collect(), chunk[0] > 0.1)])
        }
    }

    #[tokio::test]
    async fn stt_hears_the_filtered_audio_not_the_mic() {
        let spec = Spec { speech_pad_after_ms: 0, pause_flush_ms: 40, silence_timeout_ms: 2_000, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, _) = rig(spec);
        let vad = Arc::new(Vad::new(Arc::new(Halving)));
        let heard = Arc::new(Heard::default());
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, heard.clone())));
        vad_tx.send(vec![0.4; 480]).unwrap();
        for _ in 0..4 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let seg = next(&mut seg_rx).await;
        assert!(seg.pcm.contains(&0.2) && !seg.pcm.contains(&0.4), "the segment is the filtered audio");
        assert!(heard.0.lock().unwrap().contains(&0.2) && !heard.0.lock().unwrap().contains(&0.4), "and so is what STT was fed");
        ctx.halt.decommission();
        h.await.unwrap();
    }

    #[tokio::test]
    async fn a_pause_flush_waits_for_the_trailing_pad() {
        let spec = Spec { speech_pad_after_ms: 200, pause_flush_ms: 40, silence_timeout_ms: 2_000, ..Spec::default() };
        let (ctx, vad_tx, mut seg_rx, io, vad) = rig(spec);
        let h = tokio::spawn(pulse_loop(ctx.clone(), Arc::default(), io, vad, stt(&ctx, Arc::default())));
        vad_tx.send(vec![0.3; 480]).unwrap();
        for _ in 0..4 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(seg_rx.try_recv().is_err(), "40 ms of pause is not enough: the trailing pad is 200 ms");
        for _ in 0..10 {
            vad_tx.send(vec![0.0; 480]).unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let seg = next(&mut seg_rx).await;
        assert!(seg.pcm.len() >= 480 * 8, "the segment carries the trailing audio ({} samples)", seg.pcm.len());
        ctx.halt.decommission();
        h.await.unwrap();
    }
}
