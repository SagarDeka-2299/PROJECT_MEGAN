//! # Stage 1+2 — `pulse` — VAD + Silence Timer + Audio EOU
//!
//! **PULSE — Perceptual Utterance & Loudness Speech Estimator.** The always-on
//! front of the listening path: it classifies each audio chunk as speech or
//! silence, runs the silence-timeout debounce, fires barge-in when the user
//! speaks over the agent, and (optionally) drives the audio end-of-turn detector.
//!
//! ## Role in Pipeline
//! ```text
//! vad_chunks ──► pulse_loop ──► speech_segments ──► scribe_loop
//!                       │                      │
//!                       │                      └── (optional) audio_eou_tx
//!                       │                                     ↑ AudioTurnDetector
//!                       ▼
//!                Halt::trigger_barge_in()  (if AI is speaking)
//! ```
//!
//! ## Stages Merged Here
//! - **Stage 1**: VAD inference — classifies each chunk as speech or silence
//! - **Stage 2**: Silence timer — debounce before flushing speech segment
//! - **Stage 2b (optional)**: Audio end-of-turn detector — runs continuously
//!   on a rolling tail of speech audio, publishing `P(end-of-turn)` for the
//!   Verdict's fast path.
//!
//! ## Algorithm
//! 1. Receive fixed-size f32 chunk from Frame.
//! 2. Run VAD: `is_speech = vad.is_speech(&chunk).await`.
//! 3. If speech:
//!    - Set `user_talking` notify (triggers barge-in if AI is currently speaking).
//!    - Reset silence timer to `now + silence_timeout_ms`.
//!    - Accumulate chunk into speech buffer.
//!    - Append to the rolling EOU tail (capped to `audio_eou_window_ms`).
//! 4. If silence after prior speech:
//!    - If timer expired → flush speech buffer as one segment to `speech_seg_tx`.
//! 5. If silence before any speech → discard (clear accumulator).
//! 6. Every `audio_eou_run_interval_ms` while we have enough tail, dispatch a
//!    non-blocking audio detector call. The result is pushed to `audio_eou_tx`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::audio::wave::i16_bytes_to_f32;
use crate::config::Spec;
use crate::interrupt::Halt;
use crate::session::events::{emit, SessionEvent, SessionEventTx, Phase};
use crate::traits::{AudioTurnDetector, VoiceActivation};

/// Stage 1+2 loop: VAD classification + silence-timer debounce + (optional)
/// audio end-of-turn detector running on a rolling tail.
///
/// # Arguments
/// * `vad_chunk_rx`    — fixed-size i16 PCM byte chunks from [`frame_loop`]
/// * `speech_seg_tx`   — sends complete speech segments (f32) to [`scribe_loop`]
/// * `audio_detector`  — optional [`AudioTurnDetector`]; when `None`, the audio
///   fast-path is disabled and `audio_eou_tx` is never updated.
/// * `audio_eou_tx`    — optional `watch` sender for `P(end-of-turn)`. Must be
///   `Some` exactly when `audio_detector` is `Some`.
/// * `halt`          — shared interrupt bus (triggers barge-in & checks kill_switch)
/// * `vad`             — injected VAD backend (implements [`VoiceActivation`])
/// * `config`          — pipeline configuration
///
/// [`frame_loop`]: crate::stages::frame::frame_loop
/// [`scribe_loop`]: crate::stages::scribe::scribe_loop
#[allow(clippy::too_many_arguments)]
pub async fn pulse_loop(
    mut vad_chunk_rx: mpsc::Receiver<Vec<u8>>,
    speech_seg_tx: mpsc::Sender<Vec<f32>>,
    audio_detector: Option<Arc<dyn AudioTurnDetector>>,
    audio_eou_tx: Option<watch::Sender<f32>>,
    halt: Arc<Halt>,
    vad: Arc<dyn VoiceActivation>,
    config: Arc<Spec>,
    events_tx: Option<SessionEventTx>,
) {
    info!(target: "pulse", "🧠 Pulse online — threat-detection active");

    let silence_timeout = Duration::from_millis(config.silence_timeout_ms);
    let asr_max_samples = config.asr_chunk_samples();

    // Audio EOU tail buffer setup
    let sr = config.input_sample_rate_hz as usize;
    let tail_cap = sr * config.audio_eou_window_ms as usize / 1000;
    let eou_interval = Duration::from_millis(config.audio_eou_run_interval_ms as u64);
    let detector_armed = audio_detector.is_some() && audio_eou_tx.is_some();
    let mut tail: Vec<f32> = if detector_armed { Vec::with_capacity(tail_cap) } else { Vec::new() };
    let mut last_eou_run: Option<Instant> = None;
    let inflight = Arc::new(AtomicBool::new(false));

    // Announce armed-state up front so the TUI can show "🎧 listening" before
    // the first prediction lands. Stub path stays silent → TUI keeps "💤 off".
    if detector_armed {
        emit(
            &events_tx,
            SessionEvent::AudioEouArmed { threshold: config.audio_eou_threshold },
        );
    }

    // Speech accumulator: collects f32 chunks between speech onset and silence timeout
    let mut speech_acc: Vec<f32> = Vec::with_capacity(asr_max_samples);
    let mut user_was_talking = false;
    let mut silence_deadline: Option<Instant> = None;

    loop {
        // Determine how long to wait before checking the silence timer
        let timer_wait = silence_deadline.map(|d| d.saturating_duration_since(Instant::now()));

        tokio::select! {
            biased; // prefer kill_switch check

            // ── Clean shutdown ─────────────────────────────────────────────
            _ = halt.kill_switch.cancelled() => {
                info!(target: "pulse", "🔇 Pulse decommissioned");
                break;
            }

            // ── Silence timer fired ────────────────────────────────────────
            // Only armed when silence_deadline is Some and we have accumulated speech
            _ = async {
                if let Some(deadline) = silence_deadline {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    // Never resolve if no timer set
                    std::future::pending::<()>().await;
                }
            }, if silence_deadline.is_some() && user_was_talking => {
                debug!(target: "pulse", "⏱️ silence timeout — flushing speech segment ({} samples)", speech_acc.len());
                silence_deadline = None;
                user_was_talking = false;

                // User finished talking — drop back to Listening while STT
                // and the brain work in the background. Oracle will flip
                // us to Thinking when the gate fires.
                emit(&events_tx, SessionEvent::State(Phase::Listening));

                if !speech_acc.is_empty() {
                    let segment = std::mem::take(&mut speech_acc);
                    if speech_seg_tx.send(segment).await.is_err() {
                        warn!(target: "pulse", "ASR channel closed");
                        break;
                    }
                }

                // Reset EOU tail + signal — a new turn starts fresh.
                if detector_armed {
                    tail.clear();
                    last_eou_run = None;
                    if let Some(tx) = &audio_eou_tx {
                        let _ = tx.send(0.0);
                    }
                }
            }

            // ── New VAD chunk ──────────────────────────────────────────────
            maybe_chunk = vad_chunk_rx.recv() => {
                let raw = match maybe_chunk {
                    Some(c) => c,
                    None => {
                        info!(target: "pulse", "📵 VAD stream closed");
                        // Flush any remaining speech
                        if !speech_acc.is_empty() {
                            let segment = std::mem::take(&mut speech_acc);
                            let _ = speech_seg_tx.send(segment).await;
                        }
                        break;
                    }
                };

                let chunk_f32 = i16_bytes_to_f32(&raw);
                let is_speech = match vad.is_speech(&chunk_f32).await {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(target: "pulse", "VAD error: {e:#}");
                        false
                    }
                };

                // Publish a VadFrame for every evaluated chunk so the
                // TUI can render a live VAD lane. RMS is cheap; compute
                // once and reuse.
                let chunk_rms = {
                    if chunk_f32.is_empty() { 0.0 } else {
                        let s: f32 = chunk_f32.iter().map(|x| x * x).sum();
                        (s / chunk_f32.len() as f32).sqrt()
                    }
                };
                emit(&events_tx, SessionEvent::VadFrame { is_speech, rms: chunk_rms });

                if is_speech {
                    debug!(target: "pulse", "🗣️ speech detected");

                    // First speech frame in this utterance → publish a
                    // single HearingUser state transition so the consumer
                    // can light up its UI.
                    if !user_was_talking {
                        emit(&events_tx, SessionEvent::State(Phase::HearingUser));
                    }

                    // Trigger barge-in if AI is currently generating/speaking
                    // (The oracle and chorus loops watch halt.barge_in)
                    halt.trigger_barge_in();

                    // Reset silence timer
                    silence_deadline = Some(Instant::now() + silence_timeout);
                    user_was_talking = true;

                    // Accumulate (hard-cap guard: trim to asr_max_samples)
                    let remaining_capacity = asr_max_samples.saturating_sub(speech_acc.len());
                    let to_add = &chunk_f32[..chunk_f32.len().min(remaining_capacity)];
                    speech_acc.extend_from_slice(to_add);

                    // Maintain rolling EOU tail
                    if detector_armed {
                        push_tail(&mut tail, &chunk_f32, tail_cap);
                    }

                    if speech_acc.len() >= asr_max_samples {
                        // Hard flush: utterance exceeded max ASR segment size
                        info!(target: "pulse", "⚠️ ASR max segment size reached — force flushing");
                        let segment = std::mem::take(&mut speech_acc);
                        if speech_seg_tx.send(segment).await.is_err() {
                            warn!(target: "pulse", "ASR channel closed on force flush");
                            break;
                        }
                        silence_deadline = None;
                    }
                } else {
                    // Silence chunk
                    if !user_was_talking {
                        // Pre-speech silence — discard
                        speech_acc.clear();
                    } else if detector_armed {
                        // Post-speech silence: also feed into the tail so the
                        // detector sees the trailing edge (where prosody matters).
                        push_tail(&mut tail, &chunk_f32, tail_cap);
                    }
                    // Post-speech silence: keep accumulating until timer fires
                }

                // Publish the silence-timer countdown if armed.
                if let Some(d) = silence_deadline {
                    let remaining = d.saturating_duration_since(Instant::now()).as_millis() as u64;
                    emit(&events_tx, SessionEvent::SilenceCountdown { remaining_ms: remaining });
                }

                // ── Dispatch audio EOU detector on a cadence ──────────────
                if detector_armed && user_was_talking && !tail.is_empty() {
                    let due = last_eou_run.map_or(true, |t| t.elapsed() >= eou_interval);
                    if due && !inflight.load(Ordering::Acquire) {
                        last_eou_run = Some(Instant::now());
                        if let (Some(det), Some(tx)) =
                            (audio_detector.clone(), audio_eou_tx.clone())
                        {
                            let snapshot = tail.clone();
                            let inflight_clone = inflight.clone();
                            let events_tx_clone = events_tx.clone();
                            let threshold = config.audio_eou_threshold;
                            inflight.store(true, Ordering::Release);
                            tokio::spawn(async move {
                                let res = det.predict(&snapshot).await;
                                inflight_clone.store(false, Ordering::Release);
                                match res {
                                    Ok(prob) => {
                                        let _ = tx.send(prob);
                                        emit(&events_tx_clone, SessionEvent::AudioEou { prob, threshold });
                                    }
                                    Err(e) => {
                                        warn!(
                                            target: "pulse",
                                            error = %e,
                                            "audio EOU detector errored",
                                        );
                                        // Surface to TUI so the user can see
                                        // why the lane never moves off
                                        // "🎧 listening" — instead of silent
                                        // failure mode.
                                        emit(
                                            &events_tx_clone,
                                            SessionEvent::Warn(format!("audio EOU: {e:#}")),
                                        );
                                    }
                                }
                            });
                        }
                    }
                }

                let _ = timer_wait; // suppress unused warning
            }
        }
    }
}

/// Append `chunk` to `tail`, capping total length to `cap` by dropping from
/// the front. Cheap when the cap isn't reached (most of the time).
fn push_tail(tail: &mut Vec<f32>, chunk: &[f32], cap: usize) {
    if cap == 0 {
        return;
    }
    tail.extend_from_slice(chunk);
    if tail.len() > cap {
        let drop = tail.len() - cap;
        tail.drain(0..drop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::EnergyVad;
    use std::time::Duration;
    use tokio::sync::mpsc;

    /// Continuous speech with no intervening silence must still produce a
    /// segment: once the accumulator hits `asr_chunk_samples` the loop
    /// force-flushes instead of buffering unboundedly.
    #[tokio::test]
    async fn force_flush_on_max_segment() {
        let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>(64);
        let (seg_tx, mut seg_rx) = mpsc::channel::<Vec<f32>>(8);
        let halt = Arc::new(Halt::new());
        let vad: Arc<dyn VoiceActivation> = Arc::new(EnergyVad::default());

        // Shrink the max segment so the test flushes quickly: 100 ms @ 16 kHz
        // = 1600 samples.
        let mut spec = Spec::default();
        spec.asr_chunk_duration_ms = 100;
        let cfg = Arc::new(spec);
        let max_samples = cfg.asr_chunk_samples();

        let handle = tokio::spawn(pulse_loop(
            chunk_rx,
            seg_tx,
            None, // no audio EOU detector
            None,
            halt.clone(),
            vad,
            cfg,
            None,
        ));

        // 480-sample chunks of loud (~0.24 amplitude) audio → always "speech".
        let loud_chunk: Vec<u8> = vec![8000i16; 480]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        // 6 × 480 = 2880 samples > 1600 → force flush before any silence.
        for _ in 0..6 {
            chunk_tx.send(loud_chunk.clone()).await.unwrap();
        }

        let seg = tokio::time::timeout(Duration::from_millis(500), seg_rx.recv())
            .await
            .expect("no segment emitted on continuous speech")
            .expect("segment channel closed");

        assert!(
            seg.len() >= max_samples,
            "force-flushed segment {} shorter than max {}",
            seg.len(),
            max_samples
        );

        halt.decommission();
        let _ = handle.await;
    }
}
