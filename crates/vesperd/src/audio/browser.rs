//! A call on the web app's audio: the browser's mic arrives over the remote
//! door, and the reply goes back the same way. The session already paces its
//! output in real time (a little ahead), so each chunk is forwarded as it
//! comes and the browser's jitter buffer absorbs the network; pacing it a
//! second time here would drift late and starve that buffer. The browser
//! cancels its own echo (`getUserMedia` with `echoCancellation`).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use vesper::audio::i16_bytes_to_f32;

use super::file::Shared;
use super::Meter;

/// The web app's playback buffer plus the network, added to the session's
/// output latency so the heard prefix on barge-in stays accurate.
// ponytail: fixed slack; Fish pieces arrive up to ~0.5 s late at p99 (traced),
// so 300 ms leaves ~2 % of sentences with a gap. Adapt it to the measured
// lateness if that still shows.
pub const BROWSER_LATENCY_MS: u32 = 300;

/// A running browser link. Drop to stop.
pub struct BrowserAudio {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
    hung_up: Option<oneshot::Receiver<()>>,
}

impl BrowserAudio {
    /// `mic` / `speaker`: the browser's ends (i16 LE mono at the session's
    /// input / output rates); `mic_tx` / `spk_rx`: the session's.
    pub fn start(mut mic: mpsc::UnboundedReceiver<Vec<u8>>, speaker: mpsc::Sender<Vec<u8>>, mic_tx: mpsc::UnboundedSender<Vec<u8>>, spk_rx: mpsc::Receiver<Vec<u8>>) -> Self {
        let shared = Arc::new(Shared::default());
        let (gone, hung_up) = oneshot::channel();
        let mic_task = {
            let shared = shared.clone();
            tokio::spawn(async move {
                while let Some(pcm) = mic.recv().await {
                    shared.set_mic(&i16_bytes_to_f32(&pcm));
                    if mic_tx.send(pcm).is_err() {
                        return; // the session ended first
                    }
                }
                let _ = gone.send(());
            })
        };
        let speaker_task = tokio::spawn(forward(spk_rx, shared.clone(), speaker));
        Self { shared, tasks: vec![mic_task, speaker_task], hung_up: Some(hung_up) }
    }

    pub fn flush(&self) {
        self.shared.flush();
    }

    pub fn meter(&self) -> Meter {
        self.shared.meter()
    }

    /// Resolves once the browser has gone away (its mic closed).
    pub async fn hung_up(&mut self) {
        let Some(rx) = self.hung_up.as_mut() else { return std::future::pending().await };
        // `Err`: the mic task stopped for another reason (the session ended).
        if rx.await.is_err() {
            std::future::pending::<()>().await;
        }
        self.hung_up = None;
    }
}

/// Hand each reply chunk to the browser as the session releases it, metering
/// it; a flush (barge-in) drops what is still queued here.
async fn forward(mut rx: mpsc::Receiver<Vec<u8>>, shared: Arc<Shared>, out: mpsc::Sender<Vec<u8>>) {
    let mut seen = shared.flush_gen();
    loop {
        let pcm = match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            Ok(Some(pcm)) => pcm,
            Ok(None) => return,
            Err(_) => {
                shared.set_speaker(&[]);
                continue;
            }
        };
        if shared.flush_gen() != seen {
            seen = shared.flush_gen();
            while rx.try_recv().is_ok() {}
            continue;
        }
        shared.set_speaker(&i16_bytes_to_f32(&pcm));
        if out.send(pcm).await.is_err() {
            return; // the browser is gone
        }
    }
}

impl Drop for BrowserAudio {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}
