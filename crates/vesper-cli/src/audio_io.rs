//! Microphone capture and speaker playback via `cpal`.
//!
//! `cpal::Stream` is `!Send` on macOS, so each stream lives on a dedicated
//! `std::thread` that owns it. The cpal hardware callback pushes/pops from
//! tokio channels so the rest of the app can stay async.
//!
//! All audio inside the pipeline is **mono i16 LE bytes** at the configured
//! sample rate. Resampling between the device's native rate and the pipeline
//! rate is done here via a simple linear interpolator — good enough for
//! speech, not for hi-fi.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use anyhow::{anyhow, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate};
use tokio::sync::mpsc;

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    _join: thread::JoinHandle<()>,
}

impl AudioCapture {
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        // Detach the thread — it observes `stop` on next callback and drops the stream.
        // We don't .join() because the cpal callback thread is OS-managed.
    }
}

pub struct AudioPlayback {
    stop: Arc<AtomicBool>,
    flush: Arc<AtomicBool>,
    _join: thread::JoinHandle<()>,
}

impl AudioPlayback {
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Shared flag the pipeline raises on barge-in to flush queued playback so
    /// VESPER stops speaking immediately. The output callback clears the buffer
    /// and resets the flag.
    pub fn flush_flag(&self) -> Arc<AtomicBool> {
        self.flush.clone()
    }
}

/// Spawn a microphone capture thread. The thread opens the default input
/// device, downsamples to `target_rate` mono i16, and sends fixed-ish PCM
/// byte chunks to `pcm_tx`.
pub fn start_capture(
    target_rate: u32,
    pcm_tx: mpsc::Sender<Vec<u8>>,
) -> anyhow::Result<AudioCapture> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();

    let (init_tx, init_rx) = std::sync::mpsc::channel::<anyhow::Result<()>>();

    let join = thread::spawn(move || {
        match run_capture(target_rate, pcm_tx, stop_clone, init_tx) {
            Ok(()) => {}
            Err(e) => tracing::error!(target: "audio_io", "capture thread exited: {e:#}"),
        }
    });

    // Wait briefly for the thread to confirm it opened the device.
    match init_rx.recv() {
        Ok(Ok(())) => Ok(AudioCapture { stop, _join: join }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(anyhow!("capture thread died before reporting init status")),
    }
}

fn run_capture(
    target_rate: u32,
    pcm_tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::Sender<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .context("no default input device")?;
    let supported = device.default_input_config().context("default input config")?;

    let device_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();

    tracing::info!(
        target: "audio_io",
        device_rate, channels, ?format, target_rate,
        "🎤 mic opened"
    );

    let mut resampler = LinearResampler::new(device_rate, target_rate);

    let err_fn = |err| tracing::error!(target: "audio_io", "mic stream error: {err}");

    let stream = match format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            {
                let pcm_tx = pcm_tx.clone();
                let stop = stop.clone();
                move |data: &[f32], _| {
                    if stop.load(Ordering::Relaxed) { return; }
                    let mono = downmix_f32(data, channels);
                    let resampled = resampler.process(&mono);
                    if resampled.is_empty() { return; }
                    let bytes = f32_to_i16_bytes(&resampled);
                    let _ = pcm_tx.try_send(bytes);
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => device.build_input_stream(
            &config,
            {
                let pcm_tx = pcm_tx.clone();
                let stop = stop.clone();
                move |data: &[i16], _| {
                    if stop.load(Ordering::Relaxed) { return; }
                    let f: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                    let mono = downmix_f32(&f, channels);
                    let resampled = resampler.process(&mono);
                    if resampled.is_empty() { return; }
                    let bytes = f32_to_i16_bytes(&resampled);
                    let _ = pcm_tx.try_send(bytes);
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::U16 => device.build_input_stream(
            &config,
            {
                let pcm_tx = pcm_tx.clone();
                let stop = stop.clone();
                move |data: &[u16], _| {
                    if stop.load(Ordering::Relaxed) { return; }
                    let f: Vec<f32> = data
                        .iter()
                        .map(|&s| (s as f32 - 32768.0) / 32768.0)
                        .collect();
                    let mono = downmix_f32(&f, channels);
                    let resampled = resampler.process(&mono);
                    if resampled.is_empty() { return; }
                    let bytes = f32_to_i16_bytes(&resampled);
                    let _ = pcm_tx.try_send(bytes);
                }
            },
            err_fn,
            None,
        )?,
        other => {
            let _ = init_tx.send(Err(anyhow!("unsupported input sample format: {other:?}")));
            return Ok(());
        }
    };

    stream.play().context("starting input stream")?;
    let _ = init_tx.send(Ok(()));

    // Park the thread; the cpal stream stays alive in this scope until we drop it.
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(std::time::Duration::from_millis(50));
    }
    drop(stream);
    Ok(())
}

/// Spawn a speaker playback thread. The thread opens the default output
/// device, upsamples i16 PCM bytes received on `pcm_rx` from `source_rate`
/// to the device rate, and pushes them through cpal.
pub fn start_playback(
    source_rate: u32,
    pcm_rx: mpsc::Receiver<Vec<u8>>,
) -> anyhow::Result<AudioPlayback> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    let flush = Arc::new(AtomicBool::new(false));
    let flush_clone = flush.clone();

    let (init_tx, init_rx) = std::sync::mpsc::channel::<anyhow::Result<()>>();

    let join = thread::spawn(move || {
        match run_playback(source_rate, pcm_rx, stop_clone, flush_clone, init_tx) {
            Ok(()) => {}
            Err(e) => tracing::error!(target: "audio_io", "playback thread exited: {e:#}"),
        }
    });

    match init_rx.recv() {
        Ok(Ok(())) => Ok(AudioPlayback { stop, flush, _join: join }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(anyhow!("playback thread died before reporting init status")),
    }
}

fn run_playback(
    source_rate: u32,
    pcm_rx: mpsc::Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    flush: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::Sender<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("no default output device")?;

    // Try to ask the device for our pipeline's exact rate first; fall back to
    // its default config on failure.
    let target_native = SampleRate(source_rate);
    let supported = device
        .supported_output_configs()
        .ok()
        .and_then(|iter| {
            iter.filter(|c| c.channels() >= 1)
                .find_map(|c| {
                    if c.min_sample_rate() <= target_native && c.max_sample_rate() >= target_native {
                        Some(c.with_sample_rate(target_native))
                    } else {
                        None
                    }
                })
        });

    let chosen = match supported {
        Some(s) => s,
        None => device.default_output_config().context("default output config")?,
    };

    let device_rate = chosen.sample_rate().0;
    let channels = chosen.channels() as usize;
    let format = chosen.sample_format();
    let config: cpal::StreamConfig = chosen.into();

    tracing::info!(
        target: "audio_io",
        device_rate, channels, ?format, source_rate,
        "🔊 speaker opened"
    );

    // Pre-buffered samples (mono f32 at device_rate) waiting to be drained
    // into the cpal callback. We push from the tokio channel reader below.
    let buf = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<f32>::new()));
    let buf_for_cb = buf.clone();
    // Barge-in flush flag, checked in the output callback (see `run_playback`'s
    // feed loop and `AudioPlayback::flush_flag`).
    let flush_cb = flush.clone();

    let err_fn = |err| tracing::error!(target: "audio_io", "speaker stream error: {err}");

    let stream = match format {
        SampleFormat::F32 => device.build_output_stream(
            &config,
            move |out: &mut [f32], _| {
                let mut q = buf_for_cb.lock().unwrap();
                if flush_cb.swap(false, Ordering::Relaxed) { q.clear(); }
                for frame in out.chunks_mut(channels) {
                    let s = q.pop_front().unwrap_or(0.0);
                    for ch in frame.iter_mut() { *ch = s; }
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => device.build_output_stream(
            &config,
            move |out: &mut [i16], _| {
                let mut q = buf_for_cb.lock().unwrap();
                if flush_cb.swap(false, Ordering::Relaxed) { q.clear(); }
                for frame in out.chunks_mut(channels) {
                    let s = q.pop_front().unwrap_or(0.0);
                    let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    for ch in frame.iter_mut() { *ch = v; }
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::U16 => device.build_output_stream(
            &config,
            move |out: &mut [u16], _| {
                let mut q = buf_for_cb.lock().unwrap();
                if flush_cb.swap(false, Ordering::Relaxed) { q.clear(); }
                for frame in out.chunks_mut(channels) {
                    let s = q.pop_front().unwrap_or(0.0);
                    let v = ((s.clamp(-1.0, 1.0) + 1.0) * 32767.5) as u16;
                    for ch in frame.iter_mut() { *ch = v; }
                }
            },
            err_fn,
            None,
        )?,
        other => {
            let _ = init_tx.send(Err(anyhow!("unsupported output sample format: {other:?}")));
            return Ok(());
        }
    };

    stream.play().context("starting output stream")?;
    let _ = init_tx.send(Ok(()));

    // Pull PCM bytes from the tokio channel and feed the buffer. Resample if
    // the device rate doesn't match the source rate.
    let mut resampler = LinearResampler::new(source_rate, device_rate);
    let mut pcm_rx = pcm_rx;
    // Backpressure threshold: keep at most ~1 s queued ahead. We *wait* rather
    // than drop, so the bounded upstream channels pace TTS to real time. The old
    // code dropped the OLDEST samples here — the audio about to play — which ate
    // the first words of every reply.
    let high_water = device_rate as usize;
    while !stop.load(Ordering::Relaxed) {
        // blocking_recv works because we're not in an async context here
        let Some(bytes) = pcm_rx.blocking_recv() else { break };
        // Barge-in arrived while this chunk was in flight — discard it; the
        // output callback clears whatever is already queued.
        if flush.load(Ordering::Relaxed) {
            continue;
        }
        let samples = i16_bytes_to_f32(&bytes);
        let resampled = resampler.process(&samples);

        // Backpressure: wait until the buffer drains below the high-water mark
        // before queueing more. Never drop audio that hasn't played yet.
        loop {
            if stop.load(Ordering::Relaxed) || flush.load(Ordering::Relaxed) {
                break;
            }
            let len = { buf.lock().unwrap().len() };
            if len <= high_water {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        if flush.load(Ordering::Relaxed) {
            continue;
        }
        buf.lock().unwrap().extend(resampled);
    }
    drop(stream);
    Ok(())
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn downmix_f32(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let mut out = Vec::with_capacity(interleaved.len() / channels);
    for frame in interleaved.chunks(channels) {
        let s: f32 = frame.iter().sum::<f32>() / channels as f32;
        out.push(s);
    }
    out
}

fn f32_to_i16_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn i16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|b| {
            let v = i16::from_le_bytes([b[0], b[1]]);
            v as f32 / 32768.0
        })
        .collect()
}

/// Stateful linear-interpolation resampler. Sufficient quality for speech;
/// add `rubato` if hi-fi resampling is ever needed.
pub(crate) struct LinearResampler {
    src_rate: u32,
    dst_rate: u32,
    /// Fractional read position into the source stream (samples).
    pos: f64,
    /// Carry-over of the last source sample from the previous call.
    last: f32,
    /// True until the first sample is seen.
    primed: bool,
}

impl LinearResampler {
    pub(crate) fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate,
            dst_rate,
            pos: 0.0,
            last: 0.0,
            primed: false,
        }
    }

    pub(crate) fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() { return vec![]; }
        if self.src_rate == self.dst_rate { return input.to_vec(); }

        let step = self.src_rate as f64 / self.dst_rate as f64;
        let mut out = Vec::with_capacity((input.len() as f64 / step) as usize + 1);

        // Build a virtual buffer that starts with `last`.
        // Index 0 → self.last, index 1.. → input[idx-1]
        let virt_len = input.len() + 1;
        let mut pos = if !self.primed { 1.0 } else { self.pos };
        self.primed = true;

        while pos < virt_len as f64 - 1.0 {
            let i0 = pos.floor() as usize;
            let frac = pos - i0 as f64;
            let s0 = if i0 == 0 { self.last } else { input[i0 - 1] };
            let s1 = if i0 + 1 == 0 { self.last } else { input[i0] };
            let s = s0 as f64 * (1.0 - frac) + s1 as f64 * frac;
            out.push(s as f32);
            pos += step;
        }

        // Stash trailing state.
        self.last = *input.last().unwrap();
        // pos is now ≥ virt_len-1; rebase relative to next virtual buffer
        self.pos = pos - input.len() as f64;
        out
    }
}
