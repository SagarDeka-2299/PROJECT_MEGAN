//! macOS full-duplex audio with built-in acoustic echo cancellation via the
//! **VoiceProcessingIO** audio unit (Apple's hardware-grade AEC + noise
//! suppression — what FaceTime uses).
//!
//! Unlike a filter-between-streams approach, VPIO is a *single* audio unit that
//! owns **both** the mic and the speaker, cancelling the played audio from the
//! captured signal internally. So this replaces the two separate cpal streams
//! ([`crate::audio_io`]) with one unit:
//!
//! - **Output element (0)** — a render callback pulls playback audio from a
//!   buffer fed by `spk_rx`. This both plays *and* is the AEC reference.
//! - **Input element (1)** — an input callback delivers the **echo-cancelled**
//!   mic audio, which we forward to `mic_tx`.
//!
//! The mic stays fully open while VESPER speaks, so genuine user barge-in still
//! reaches the VAD — only VESPER's own voice is removed.
//!
//! Everything runs mono at `rate` Hz (the pipeline rate); the playback feed is
//! resampled from the TTS rate down to `rate` before it reaches the unit.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::Context as _;
use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::render_callback::{self, data};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};
use coreaudio::sys;
use tokio::sync::mpsc;
use tracing::info;

use crate::audio_io::LinearResampler;

/// Owns the running VoiceProcessingIO unit + the playback-feed thread. Drop to
/// stop everything (the unit's `Drop` stops the stream and frees callbacks).
pub struct VoiceProcessor {
    _au: AudioUnit,
    stop: Arc<AtomicBool>,
    flush: Arc<AtomicBool>,
    _feed: thread::JoinHandle<()>,
}

impl Drop for VoiceProcessor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl VoiceProcessor {
    /// Shared flag the pipeline raises on barge-in to flush queued playback so
    /// VESPER stops speaking immediately. Store `true` to request a flush; the
    /// render callback clears the buffer and resets the flag.
    pub fn flush_flag(&self) -> Arc<AtomicBool> {
        self.flush.clone()
    }
}

/// Start full-duplex voice processing.
///
/// * `rate`        — pipeline/mic rate (e.g. 16 000). The unit runs mono here.
/// * `render_rate` — sample rate of the i16 bytes arriving on `spk_rx` (the TTS
///   playback rate); resampled to `rate` before being played/referenced.
/// * `mic_tx`      — echo-cancelled mic, i16 LE mono @ `rate`, to the pipeline.
/// * `spk_rx`      — audio to play, i16 LE mono @ `render_rate`, from the pipeline.
pub fn start_voice_processing(
    rate: u32,
    render_rate: u32,
    mic_tx: mpsc::Sender<Vec<u8>>,
    spk_rx: mpsc::Receiver<Vec<u8>>,
) -> anyhow::Result<VoiceProcessor> {
    let mut au = AudioUnit::new(IOType::VoiceProcessingIO)
        .context("creating VoiceProcessingIO audio unit")?;

    // coreaudio-rs's `new()` auto-calls AudioUnitInitialize, but EnableIO and
    // stream-format properties can only be set on an *uninitialized* unit
    // (otherwise: kAudioUnitErr_Initialized). Uninitialize, configure, then
    // re-initialize below.
    au.uninitialize().context("uninitializing VPIO unit for configuration")?;

    // Enable mic (input element 1) and speaker (output element 0).
    let on: u32 = 1;
    au.set_property(sys::kAudioOutputUnitProperty_EnableIO, Scope::Input, Element::Input, Some(&on))
        .context("enabling VPIO input")?;
    au.set_property(sys::kAudioOutputUnitProperty_EnableIO, Scope::Output, Element::Output, Some(&on))
        .context("enabling VPIO output")?;

    // Common client format: mono Float32 @ `rate`, on both buses.
    let fmt = StreamFormat {
        sample_rate: rate as f64,
        sample_format: SampleFormat::F32,
        flags: LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED,
        channels: 1,
    };
    let asbd = fmt.to_asbd();
    // Format of mic data we read (output scope of the input element).
    au.set_property(sys::kAudioUnitProperty_StreamFormat, Scope::Output, Element::Input, Some(&asbd))
        .context("setting VPIO mic format")?;
    // Format of playback data we provide (input scope of the output element).
    au.set_property(sys::kAudioUnitProperty_StreamFormat, Scope::Input, Element::Output, Some(&asbd))
        .context("setting VPIO speaker format")?;

    // Shared playback buffer (mono f32 @ rate), filled by the feed thread and
    // drained by the render callback.
    let play_buf = Arc::new(Mutex::new(VecDeque::<f32>::new()));

    // Barge-in flush flag. Set by the pipeline (via `VoiceProcessor::flush_flag`)
    // when the user interrupts; the render callback clears the playback buffer so
    // VESPER stops speaking immediately. Replaces the old lossy "drop oldest
    // samples" cap which chopped the *start* of every reply.
    let flush = Arc::new(AtomicBool::new(false));

    // ── Render callback: speaker output (doubles as the AEC reference) ──
    // A small jitter buffer fixes the "initial part not audible" startup
    // underrun: we hold output silent until ~50 ms is buffered, then drain
    // smoothly; on underrun (end of a reply) we re-arm for the next burst.
    {
        let play_buf = play_buf.clone();
        let flush_render = flush.clone();
        let prebuffer = (rate as usize) / 20; // 50 ms
        let mut primed = false;
        let calls = Arc::new(AtomicUsize::new(0));
        let unders = Arc::new(AtomicUsize::new(0));
        au.set_render_callback(move |args: render_callback::Args<data::Interleaved<f32>>| {
            let render_callback::Args { data, .. } = args;
            let mut q = play_buf.lock().unwrap();
            // Barge-in: drop everything still queued so VESPER goes silent at
            // once, and re-arm the prebuffer for the next reply.
            if flush_render.swap(false, Ordering::Relaxed) {
                q.clear();
                primed = false;
            }
            if !primed && q.len() >= prebuffer {
                primed = true;
            }
            if primed {
                for s in data.buffer.iter_mut() {
                    match q.pop_front() {
                        Some(v) => *s = v,
                        None => {
                            *s = 0.0;
                            primed = false; // underran → re-prime next burst
                            unders.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            } else {
                for s in data.buffer.iter_mut() {
                    *s = 0.0;
                }
            }
            let n = calls.fetch_add(1, Ordering::Relaxed);
            if n % 250 == 0 {
                info!(target: "aec", buf = data.buffer.len(), depth = q.len(), underruns = unders.load(Ordering::Relaxed), "render");
            }
            Ok(())
        })
        .context("setting VPIO render callback")?;
    }

    // ── Input callback: echo-cancelled mic → pipeline ──
    {
        let calls = Arc::new(AtomicUsize::new(0));
        au.set_input_callback(move |args: render_callback::Args<data::Interleaved<f32>>| {
            let render_callback::Args { data, .. } = args;
            let mut sum = 0.0f64;
            let mut bytes = Vec::with_capacity(data.buffer.len() * 2);
            for &s in data.buffer.iter() {
                sum += (s as f64) * (s as f64);
                let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            let n = calls.fetch_add(1, Ordering::Relaxed);
            if n % 250 == 0 {
                let rms = (sum / data.buffer.len().max(1) as f64).sqrt();
                info!(target: "aec", buf = data.buffer.len(), rms = format!("{rms:.4}"), "mic (post-AEC)");
            }
            // Realtime thread: never block. Drop the frame if the pipeline is
            // momentarily behind rather than stalling the audio unit.
            let _ = mic_tx.try_send(bytes);
            Ok(())
        })
        .context("setting VPIO input callback")?;
    }

    au.initialize().context("initializing VPIO unit")?;
    au.start().context("starting VPIO unit")?;

    // ── Playback feed thread: spk_rx → resample → play_buf ──
    let stop = Arc::new(AtomicBool::new(false));
    let feed = {
        let stop = stop.clone();
        let play_buf = play_buf.clone();
        let flush_feed = flush.clone();
        let mut spk_rx = spk_rx;
        let mut resampler = LinearResampler::new(render_rate, rate);
        // Backpressure threshold: keep at most ~1 s of audio queued ahead. We
        // *wait* (never drop) so the bounded upstream channels pace TTS to real
        // time. The old code dropped the OLDEST samples here — i.e. the audio
        // about to play — which silently ate the first words of every reply.
        let high_water = rate as usize; // ~1 s
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let Some(bytes) = spk_rx.blocking_recv() else { break };
                // Barge-in arrived while this chunk was in flight — discard it;
                // the render callback clears whatever is already queued.
                if flush_feed.load(Ordering::Relaxed) {
                    continue;
                }
                let samples = i16_bytes_to_f32(&bytes);
                let resampled = resampler.process(&samples);

                // Backpressure: wait until the buffer drains below the high-water
                // mark before queueing more. Never drop audio that hasn't played.
                loop {
                    if stop.load(Ordering::Relaxed) || flush_feed.load(Ordering::Relaxed) {
                        break;
                    }
                    let len = { play_buf.lock().unwrap().len() };
                    if len <= high_water {
                        break;
                    }
                    thread::sleep(std::time::Duration::from_millis(5));
                }
                // If a barge-in landed during the wait, drop this chunk too.
                if flush_feed.load(Ordering::Relaxed) {
                    continue;
                }
                play_buf.lock().unwrap().extend(resampled);
            }
        })
    };

    info!(target: "aec", rate, render_rate, "🎙️🔊 VoiceProcessingIO duplex (AEC) online");
    Ok(VoiceProcessor { _au: au, stop, flush, _feed: feed })
}

fn i16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect()
}
