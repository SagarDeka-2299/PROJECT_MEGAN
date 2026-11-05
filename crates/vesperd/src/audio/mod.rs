//! # `audio` — where a call's sound comes from and goes to
//!
//! [`Duplex`] owns this machine's microphone and speaker for one call and
//! connects them to the session's PCM channels; [`BrowserAudio`] does the same
//! for the web app's browser, and [`FileAudio`] for headless runs. Two device
//! backends, chosen at build time:
//!
//! - **VoiceProcessingIO** (`cfg(vpio)`, the macOS default): one Apple audio
//!   unit owns mic + speaker and cancels echo in the OS.
//! - **cpal** (everything else): separate input/output streams, optionally with
//!   WebRTC AEC3 (`aec-webrtc`) between them.
//!
//! Both share [`ring`]: device callbacks are real-time safe, all DSP happens on
//! worker threads. Dropping a `Duplex` stops the device and joins every thread.

#[cfg(feature = "aec-webrtc")]
mod aec;
mod browser;
#[cfg(not(vpio))]
mod cpal_io;
mod file;
mod ring;
#[cfg(vpio)]
mod vpio;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;

use tokio::sync::mpsc;

#[cfg(feature = "aec-webrtc")]
pub use aec::EchoCanceller as Aec;
pub use browser::BrowserAudio;
#[cfg(feature = "remote")]
pub use browser::BROWSER_LATENCY_MS;
pub use file::FileAudio;
pub use ring::PLAYBACK_LATENCY_MS;

/// No echo canceller in this build (uninhabited: `Option<Arc<Aec>>` is always `None`).
#[cfg(not(feature = "aec-webrtc"))]
pub enum Aec {}

#[cfg(not(feature = "aec-webrtc"))]
impl Aec {
    fn render(&self, _: &[f32]) {
        match *self {}
    }
    fn capture(&self, _: &[f32]) -> Vec<f32> {
        match *self {}
    }
}

/// Current mic / speaker RMS levels in `[0, 1]`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Levels {
    pub mic: f32,
    pub speaker: f32,
}

/// Reads a call's current levels (shared with the doors).
pub type Meter = Arc<dyn Fn() -> Levels + Send + Sync>;

/// A running mic + speaker pair. Drop to stop.
pub struct Duplex {
    shared: Arc<ring::Shared>,
    // Dropped after `Drop::drop` has joined the workers; the callbacks only
    // touch their own ring ends, so outliving the workers briefly is harmless.
    #[cfg(vpio)]
    _device: vpio::Device,
    #[cfg(not(vpio))]
    _device: cpal_io::Device,
    workers: Vec<JoinHandle<()>>,
}

impl Duplex {
    /// Open the default devices. Mic audio is delivered to `mic_tx` as i16 LE
    /// mono @ `input_rate`; `spk_rx` (i16 LE mono @ `output_rate`) is played.
    pub fn start(
        input_rate: u32,
        output_rate: u32,
        mic_tx: mpsc::UnboundedSender<Vec<u8>>,
        spk_rx: mpsc::Receiver<Vec<u8>>,
    ) -> anyhow::Result<Self> {
        let shared = Arc::new(ring::Shared::default());
        #[cfg(vpio)]
        let (device, workers) = vpio::start(input_rate, output_rate, mic_tx, spk_rx, shared.clone())?;
        #[cfg(not(vpio))]
        let (device, workers) = cpal_io::start(input_rate, output_rate, mic_tx, spk_rx, shared.clone())?;
        Ok(Self { shared, _device: device, workers })
    }

    /// Drop all queued playback now (on barge-in).
    pub fn flush(&self) {
        self.shared.flush();
    }

    pub fn meter(&self) -> Meter {
        let s = self.shared.clone();
        Arc::new(move || {
            let (mic, speaker) = s.levels();
            Levels { mic, speaker }
        })
    }
}

/// Record `seconds` of this machine's mic (blocks; no call may hold the
/// devices): mono f32 at `input_rate`.
pub fn record(seconds: u32, input_rate: u32, output_rate: u32) -> anyhow::Result<Vec<f32>> {
    let (mic_tx, mut mic_rx) = mpsc::unbounded_channel();
    let (_speaker, spk_rx) = mpsc::channel(4);
    let duplex = Duplex::start(input_rate, output_rate, mic_tx, spk_rx)?;
    std::thread::sleep(std::time::Duration::from_secs(seconds as u64));
    drop(duplex);
    let mut pcm = Vec::new();
    while let Ok(chunk) = mic_rx.try_recv() {
        pcm.extend(vesper::audio::i16_bytes_to_f32(&chunk));
    }
    Ok(pcm)
}

impl Drop for Duplex {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}
