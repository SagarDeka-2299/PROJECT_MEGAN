//! Headless audio for demos and end-to-end runs without a microphone.
//!
//! Set `VESPER_MIC_FILE=a.wav,b.wav` and a call "hears" each 16-bit PCM WAV
//! in turn, in real time, with `VESPER_MIC_GAP_MS` (default 7000) of silence
//! after each one, then silence for good. Speaker output is paced like a
//! real device and metered, but never played. `say -o a.wav
//! --data-format=LEI16@16000 "hello"` makes a suitable file on macOS.

use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use vesper::audio::{f32_to_i16_bytes, i16_bytes_to_f32, rms, Resampler};

use super::{Levels, Meter};

const CHUNK_MS: u64 = 20;

/// Levels + the flush signal, shared with the speaker task (also used by
/// [`super::BrowserAudio`]).
#[derive(Default)]
pub(super) struct Shared {
    mic: AtomicU32,
    speaker: AtomicU32,
    flush_gen: AtomicU64,
}

impl Shared {
    pub(super) fn set_mic(&self, pcm: &[f32]) {
        self.mic.store(rms(pcm).to_bits(), Ordering::Relaxed);
    }

    pub(super) fn flush(&self) {
        self.flush_gen.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn flush_gen(&self) -> u64 {
        self.flush_gen.load(Ordering::Relaxed)
    }

    pub(super) fn set_speaker(&self, pcm: &[f32]) {
        let level = if pcm.is_empty() { 0.0 } else { rms(pcm) };
        self.speaker.store(level.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn meter(self: &Arc<Self>) -> Meter {
        let s = self.clone();
        Arc::new(move || {
            let get = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
            Levels { mic: get(&s.mic), speaker: get(&s.speaker) }
        })
    }
}

/// A running file "microphone" + muted "speaker". Drop to stop.
pub struct FileAudio {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl FileAudio {
    /// `files`: comma-separated WAV paths.
    pub fn start(files: &str, input_rate: u32, output_rate: u32, mic_tx: mpsc::UnboundedSender<Vec<u8>>, spk_rx: mpsc::Receiver<Vec<u8>>) -> anyhow::Result<Self> {
        let gap = std::env::var("VESPER_MIC_GAP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(7_000u64);
        let clips = files.split(',').map(|f| read_wav(Path::new(f.trim()), input_rate)).collect::<anyhow::Result<Vec<_>>>()?;
        let shared = Arc::new(Shared::default());
        let chunk = (input_rate as u64 * CHUNK_MS / 1000) as usize;
        let mic = {
            let shared = shared.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(CHUNK_MS));
                // Each clip, then its gap; then silence for good.
                let gap = vec![0.0f32; (input_rate as u64 * gap / 1000) as usize];
                let feed: Vec<f32> = clips.into_iter().flat_map(|c| c.into_iter().chain(gap.iter().copied())).collect();
                let silence = vec![0.0f32; chunk];
                let mut pieces = feed.chunks(chunk);
                loop {
                    tick.tick().await;
                    let piece = pieces.next().unwrap_or(&silence);
                    shared.set_mic(piece);
                    if mic_tx.send(f32_to_i16_bytes(piece)).is_err() {
                        return;
                    }
                }
            })
        };
        let speaker = {
            let shared = shared.clone();
            tokio::spawn(pace(spk_rx, output_rate, shared))
        };
        Ok(Self { shared, tasks: vec![mic, speaker] })
    }

    pub fn flush(&self) {
        self.shared.flush();
    }

    pub fn meter(&self) -> Meter {
        self.shared.meter()
    }
}

impl Drop for FileAudio {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// Longest piece of speaker PCM paced at once, so a flush takes effect within this.
const PIECE_MS: u64 = 100;

/// Consume speaker PCM at playback speed (like a device would), metering it;
/// a flush drops what is queued. Paced against a running deadline, not chained
/// sleeps, which each overshoot a little and drift slower than real time.
async fn pace(mut rx: mpsc::Receiver<Vec<u8>>, rate: u32, shared: Arc<Shared>) {
    let piece_len = (rate as u64 * PIECE_MS / 1000).max(1) as usize;
    let mut seen = shared.flush_gen.load(Ordering::Relaxed);
    let mut due = tokio::time::Instant::now();
    loop {
        let pcm = match tokio::time::timeout(Duration::from_millis(CHUNK_MS), rx.recv()).await {
            Ok(Some(pcm)) => pcm,
            Ok(None) => return,
            Err(_) => {
                shared.speaker.store(0f32.to_bits(), Ordering::Relaxed);
                continue;
            }
        };
        for piece in i16_bytes_to_f32(&pcm).chunks(piece_len) {
            let gen = shared.flush_gen.load(Ordering::Relaxed);
            if gen != seen {
                seen = gen;
                while rx.try_recv().is_ok() {}
                break;
            }
            shared.speaker.store(rms(piece).to_bits(), Ordering::Relaxed);
            due = due.max(tokio::time::Instant::now()); // after a pause, start from now
            due += Duration::from_secs_f64(piece.len() as f64 / rate as f64);
            tokio::time::sleep_until(due).await;
        }
    }
}

/// Mono f32 at `rate` from a 16-bit PCM WAV (channels are averaged).
fn read_wav(path: &Path, rate: u32) -> anyhow::Result<Vec<f32>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    anyhow::ensure!(bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE", "{} is not a WAV file", path.display());
    let (mut fmt, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into()?) as usize;
        let body = &bytes[at + 8..(at + 8 + len).min(bytes.len())];
        match &bytes[at..at + 4] {
            b"fmt " => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    let (fmt, data) = (fmt.context("WAV has no fmt chunk")?, data.context("WAV has no data chunk")?);
    let u16_at = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let (format, channels, file_rate, bits) = (u16_at(0), u16_at(2).max(1) as usize, u32::from_le_bytes(fmt[4..8].try_into()?), u16_at(14));
    anyhow::ensure!(format == 1 && bits == 16, "{}: need 16-bit PCM (got format {format}, {bits} bits)", path.display());
    let frames: Vec<f32> = i16_bytes_to_f32(data).chunks(channels).map(|c| c.iter().sum::<f32>() / channels as f32).collect();
    Resampler::new(file_rate, rate)?.process(&frames)
}
