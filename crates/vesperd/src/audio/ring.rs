//! The real-time-safe core shared by both audio backends.
//!
//! Device callbacks only move samples through lock-free SPSC rings
//! ([`rtrb`]): no locks, no allocation, no logging, no blocking. Everything
//! else — format conversion, band-limited resampling, echo cancellation, level
//! metering, the channel hand-off to the session — runs on two ordinary
//! worker threads:
//!
//! ```text
//! mic callback ─► [capture ring] ─► capture worker ─► resample ▸ AEC ▸ i16 ─► session input
//! session output ─► playback feeder ─► i16→f32 ▸ resample ▸ AEC ref ─► [playback ring] ─► speaker callback
//! ```
//!
//! The playback ring is kept shallow (~100 ms), so a barge-in flush silences
//! the agent quickly (fading out over [`FADE_OUT_MS`], not stopping dead) and
//! the AEC reference lines up with what actually plays.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use tokio::sync::mpsc::{self, error::TryRecvError};
use vesper::audio::{f32_to_i16_bytes, i16_bytes_to_f32, rms, Resampler};

use super::Aec;

/// Playback depth kept in the ring ahead of the device.
const PLAYBACK_RING_MS: u32 = 100;
/// Steady-state delay from handing audio to the feeder until it is audible
/// (a full ring plus a typical ~10 ms device buffer).
pub const PLAYBACK_LATENCY_MS: u32 = PLAYBACK_RING_MS + 10;
/// A flush (barge-in, hold) fades out what is playing over this, from the
/// audio already in the ring.
const FADE_OUT_MS: u32 = 80;
/// Silence held back at the start of a reply so a slow first chunk can't underrun.
const PREBUFFER_MS: u32 = 40;
/// Mic audio the capture ring can absorb if the worker stalls.
const CAPTURE_RING_MS: u32 = 500;
/// Worker poll period.
const TICK: Duration = Duration::from_millis(5);

/// State shared by the callbacks, the workers and the owning `Duplex`.
#[derive(Default)]
pub struct Shared {
    pub stop: AtomicBool,
    /// Bumped on every barge-in flush; each consumer acts on a change.
    pub flush_gen: AtomicU64,
    mic_level: AtomicU32,
    speaker_level: AtomicU32,
}

impl Shared {
    pub fn flush(&self) {
        self.flush_gen.fetch_add(1, Ordering::Relaxed);
    }
    pub fn levels(&self) -> (f32, f32) {
        let get = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        (get(&self.mic_level), get(&self.speaker_level))
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

fn store_level(a: &AtomicU32, samples: &[f32]) {
    a.store(rms(samples).to_bits(), Ordering::Relaxed);
}

// ── Playback ────────────────────────────────────────────────────────────────

/// Consumer end, owned by the speaker callback.
pub struct Renderer {
    cons: Consumer<f32>,
    shared: Arc<Shared>,
    seen_gen: u64,
    primed: bool,
    prebuffer: usize,
    /// The fade-out after a flush (preallocated: the callback never allocates).
    fade: Vec<f32>,
    fade_at: usize,
}

impl Renderer {
    /// Fill `out` (mono) — real-time safe.
    pub fn fill(&mut self, out: &mut [f32]) {
        let gen = self.shared.flush_gen.load(Ordering::Relaxed);
        if gen != self.seen_gen {
            self.seen_gen = gen;
            self.fade.clear();
            self.fade_at = 0;
            if self.primed {
                // What would have played next, ramped down to silence.
                if let Ok(chunk) = self.cons.read_chunk(self.cons.slots().min(self.fade.capacity())) {
                    let (a, b) = chunk.as_slices();
                    self.fade.extend_from_slice(a);
                    self.fade.extend_from_slice(b);
                    chunk.commit_all();
                }
                let n = self.fade.len() as f32;
                self.fade.iter_mut().enumerate().for_each(|(i, s)| *s *= 1.0 - i as f32 / n);
            }
            if let Ok(chunk) = self.cons.read_chunk(self.cons.slots()) {
                chunk.commit_all();
            }
            self.primed = false;
        }
        if !self.primed && self.cons.slots() >= self.prebuffer {
            self.primed = true;
        }
        for s in out.iter_mut() {
            if let Some(&v) = self.fade.get(self.fade_at) {
                self.fade_at += 1;
                *s = v;
                continue;
            }
            *s = match (self.primed, self.cons.pop()) {
                (true, Ok(v)) => v,
                (true, Err(_)) => {
                    self.primed = false; // end of a reply: re-prime for the next one
                    0.0
                }
                (false, _) => 0.0,
            };
        }
    }
}

/// Start the playback feeder: session PCM (i16 @ `from_rate`) → ring (f32 @
/// `device_rate`). Returns the callback-side [`Renderer`] and the worker.
pub fn playback(
    rx: mpsc::Receiver<Vec<u8>>,
    from_rate: u32,
    device_rate: u32,
    shared: Arc<Shared>,
    aec: Option<Arc<Aec>>,
) -> anyhow::Result<(Renderer, JoinHandle<()>)> {
    let (prod, cons) = RingBuffer::new((device_rate * PLAYBACK_RING_MS / 1000) as usize);
    let resampler = Resampler::new(from_rate, device_rate)?;
    let seen_gen = shared.flush_gen.load(Ordering::Relaxed);
    let renderer = Renderer {
        cons,
        shared: shared.clone(),
        seen_gen,
        primed: false,
        prebuffer: (device_rate * PREBUFFER_MS / 1000) as usize,
        fade: Vec::with_capacity((device_rate * FADE_OUT_MS / 1000) as usize),
        fade_at: 0,
    };
    let worker = thread::Builder::new()
        .name("audio-playback".into())
        .spawn(move || feed(rx, prod, resampler, shared, aec, seen_gen))?;
    Ok((renderer, worker))
}

fn feed(
    mut rx: mpsc::Receiver<Vec<u8>>,
    mut prod: Producer<f32>,
    mut resampler: Resampler,
    shared: Arc<Shared>,
    aec: Option<Arc<Aec>>,
    mut seen_gen: u64,
) {
    let mut samples = Vec::new();
    while !shared.stopped() {
        let gen = shared.flush_gen.load(Ordering::Relaxed);
        if gen != seen_gen {
            // Barge-in: discard everything the session queued before it.
            seen_gen = gen;
            while rx.try_recv().is_ok() {}
        }
        let bytes = match rx.try_recv() {
            Ok(b) => b,
            Err(TryRecvError::Empty) => {
                store_level(&shared.speaker_level, &[]);
                thread::sleep(TICK);
                continue;
            }
            Err(TryRecvError::Disconnected) => break,
        };
        samples.clear();
        if let Err(e) = resampler.process_chunk(&i16_bytes_to_f32(&bytes), &mut samples) {
            tracing::warn!(target: "audio", "playback resample failed: {e:#}");
            continue;
        }
        store_level(&shared.speaker_level, &samples);
        // Backpressure: wait for ring space (the device drains in real time).
        let mut written = 0;
        while written < samples.len() {
            if shared.stopped() || shared.flush_gen.load(Ordering::Relaxed) != seen_gen {
                break;
            }
            let n = prod.slots().min(samples.len() - written);
            if n == 0 {
                thread::sleep(TICK);
                continue;
            }
            let part = &samples[written..written + n];
            // Feed the echo reference exactly as the audio enters the (shallow) ring.
            if let Some(aec) = &aec {
                aec.render(part);
            }
            for &s in part {
                let _ = prod.push(s);
            }
            written += n;
        }
    }
}

// ── Capture ─────────────────────────────────────────────────────────────────

/// Producer end, owned by the mic callback.
pub struct Capturer {
    prod: Producer<f32>,
    channels: usize,
}

impl Capturer {
    /// Downmix interleaved device frames to mono and enqueue — real-time safe
    /// (drops audio rather than block if the worker is behind).
    pub fn push<T: Copy>(&mut self, data: &[T], to_f32: impl Fn(T) -> f32) {
        let ch = self.channels.max(1);
        for frame in data.chunks(ch) {
            let s = frame.iter().map(|&x| to_f32(x)).sum::<f32>() / frame.len() as f32;
            if self.prod.push(s).is_err() {
                return;
            }
        }
    }
}

/// Start the capture worker: ring (f32 mono @ `device_rate`) → session PCM
/// (i16 @ `to_rate`). Returns the callback-side [`Capturer`] and the worker.
pub fn capture(
    tx: mpsc::UnboundedSender<Vec<u8>>,
    device_rate: u32,
    channels: usize,
    to_rate: u32,
    shared: Arc<Shared>,
    aec: Option<Arc<Aec>>,
) -> anyhow::Result<(Capturer, JoinHandle<()>)> {
    let (prod, cons) = RingBuffer::new((device_rate * CAPTURE_RING_MS / 1000) as usize);
    let resampler = Resampler::new(device_rate, to_rate)?;
    let worker = thread::Builder::new()
        .name("audio-capture".into())
        .spawn(move || drain(cons, resampler, tx, shared, aec))?;
    Ok((Capturer { prod, channels }, worker))
}

fn drain(
    mut cons: Consumer<f32>,
    mut resampler: Resampler,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    shared: Arc<Shared>,
    aec: Option<Arc<Aec>>,
) {
    let (mut raw, mut samples) = (Vec::new(), Vec::new());
    while !shared.stopped() {
        thread::sleep(TICK);
        let Ok(chunk) = cons.read_chunk(cons.slots()) else { continue };
        if chunk.is_empty() {
            continue;
        }
        raw.clear();
        raw.extend(chunk);
        samples.clear();
        if let Err(e) = resampler.process_chunk(&raw, &mut samples) {
            tracing::warn!(target: "audio", "capture resample failed: {e:#}");
            continue;
        }
        if let Some(aec) = &aec {
            samples = aec.capture(&samples);
        }
        if samples.is_empty() {
            continue;
        }
        store_level(&shared.mic_level, &samples);
        // Unbounded: the capture thread never waits on the session.
        if tx.send(f32_to_i16_bytes(&samples)).is_err() {
            return; // session gone
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_empties_the_ring_and_silences_output() {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel(8);
        let (mut r, worker) = playback(rx, 16_000, 16_000, shared.clone(), None).unwrap();
        tx.blocking_send(f32_to_i16_bytes(&[0.5; 1_000])).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let mut out = [0.0f32; 64];
        r.fill(&mut out);
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 0.01), "plays queued audio");
        shared.flush();
        let mut fade = vec![0.0f32; (16_000 * FADE_OUT_MS / 1000) as usize];
        r.fill(&mut fade);
        assert!((fade[0] - 0.5).abs() < 0.01 && fade.windows(2).all(|w| w[1] <= w[0]), "fades out what was playing");
        assert!(*fade.last().unwrap() < 0.01, "down to silence");
        r.fill(&mut out);
        assert!(out.iter().all(|&s| s == 0.0), "silent right after the fade");
        shared.stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
    }

    #[test]
    fn capture_downmixes_and_converts() {
        let shared = Arc::new(Shared::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (mut c, worker) = capture(tx, 16_000, 2, 16_000, shared.clone(), None).unwrap();
        c.push(&[0.5f32, 0.5, 0.5, 0.5], |x| x);
        let bytes = rx.blocking_recv().unwrap();
        assert_eq!(i16_bytes_to_f32(&bytes).len(), 2, "two stereo frames → two mono samples");
        shared.stop.store(true, Ordering::Relaxed);
        drop(rx);
        worker.join().unwrap();
    }
}
