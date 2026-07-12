//! [`KokoroSynth`] — the dedicated-thread Kokoro-82M TTS engine.

use std::thread::{self, JoinHandle};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use vesper::traits::SpeechSynth;

use kokoros::tts::koko::TTSKoko;

use crate::config::KokoroConfig;
use crate::resample::Resampler;

/// Kokoro-82M's native output sample rate.
const KOKORO_NATIVE_SR: u32 = 24_000;

/// One synthesis request handed to the worker thread.
struct Request {
    text: String,
    reply: oneshot::Sender<anyhow::Result<Vec<f32>>>,
}

/// Plug-and-play [`SpeechSynth`] backed by Kokoro-82M ONNX.
///
/// Models load on a dedicated OS thread named `kokoro-tts` (via a one-off
/// current-thread Tokio runtime — upstream `TTSKoko::new` is async because it
/// may auto-download weights). After load, per-request synthesis is
/// synchronous and runs entirely on the dedicated thread, so Tokio worker
/// threads are never blocked.
///
/// On drop, the channel closes, the worker exits its loop, and the thread is
/// joined.
pub struct KokoroSynth {
    // Option so Drop can take + drop it *before* joining the worker — closing
    // the channel is what tells the worker to exit, so we must release this
    // sender first or the join would deadlock.
    tx: Option<mpsc::Sender<Request>>,
    target_sample_rate_hz: u32,
    worker: Option<JoinHandle<()>>,
}

impl KokoroSynth {
    /// Construct a [`KokoroSynth`] and start its dedicated worker thread.
    ///
    /// Model + voices files are loaded by the worker on first use. If either
    /// path is missing, upstream `TTSKoko::new` will auto-download from the
    /// kokoro-onnx GitHub release. For offline deployments, pre-fetch the
    /// files and pass existing paths.
    ///
    /// # Errors
    ///
    /// Returns an error only if the resampler fails to initialise or the
    /// worker thread cannot be spawned. ONNX/load failures surface
    /// asynchronously from the worker (the first `synthesize` call will
    /// return the load error — or in the current upstream, the worker simply
    /// holds an unusable model; future versions may propagate that).
    pub fn spawn(cfg: KokoroConfig) -> anyhow::Result<Self> {
        let resampler = Resampler::new(KOKORO_NATIVE_SR, cfg.target_sample_rate_hz)?;
        let (tx, rx) = mpsc::channel::<Request>(cfg.request_queue_capacity);

        // If the configured paths point at real files, use them; otherwise
        // extract the binary-embedded blobs to the cache dir and use those.
        let (model_path, voices_path) =
            if cfg.model_path.exists() && cfg.voices_path.exists() {
                (
                    cfg.model_path.to_string_lossy().into_owned(),
                    cfg.voices_path.to_string_lossy().into_owned(),
                )
            } else {
                let (m, v) = crate::embedded::extract()?;
                (m.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())
            };
        let voice = cfg.voice.clone();
        let lang = cfg.lang.clone();
        let speed = cfg.speed;
        let initial_silence = cfg.initial_silence;

        let worker = thread::Builder::new()
            .name("kokoro-tts".into())
            .spawn(move || {
                worker_main(
                    rx,
                    model_path,
                    voices_path,
                    voice,
                    lang,
                    speed,
                    initial_silence,
                    resampler,
                )
            })?;

        Ok(Self {
            tx: Some(tx),
            target_sample_rate_hz: cfg.target_sample_rate_hz,
            worker: Some(worker),
        })
    }

    /// Sample rate of the `Vec<f32>` returned by [`SpeechSynth::synthesize`].
    pub fn target_sample_rate_hz(&self) -> u32 {
        self.target_sample_rate_hz
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_main(
    mut rx: mpsc::Receiver<Request>,
    model_path: String,
    voices_path: String,
    voice: String,
    lang: String,
    speed: f32,
    initial_silence: Option<usize>,
    mut resampler: Resampler,
) {
    // Host a current-thread Tokio runtime just to drive `TTSKoko::new`
    // (which is async because it may auto-download). After load, per-request
    // synthesis (`tts_raw_audio`) is purely synchronous and does not need
    // this runtime.
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            warn!(target: "kokoro", "failed to start runtime: {e:#}");
            return;
        }
    };

    let koko = rt.block_on(TTSKoko::new(&model_path, &voices_path));
    info!(
        target: "kokoro",
        voice = %voice,
        lang = %lang,
        "🧠 kokoro-tts worker online"
    );

    while let Some(req) = rx.blocking_recv() {
        let result: anyhow::Result<Vec<f32>> = (|| {
            let wav_24k = koko
                .tts_raw_audio(
                    &req.text,
                    &lang,
                    &voice,
                    speed,
                    initial_silence,
                    None,
                    None,
                    None,
                )
                .map_err(|e| anyhow::anyhow!("kokoro tts_raw_audio: {e}"))?;
            resampler.process(&wav_24k)
        })();

        if let Err(e) = &result {
            warn!(target: "kokoro", "synthesis error: {e:#}");
        }
        // If the awaiting caller dropped its receiver (e.g. cancelled), the
        // send fails — that's fine, we just discard the result.
        let _ = req.reply.send(result);
    }
    info!(target: "kokoro", "🔇 kokoro-tts worker exiting");
}

#[async_trait]
impl SpeechSynth for KokoroSynth {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("kokoro-tts already shut down"))?;
        tx.send(Request {
            text: text.to_string(),
            reply: reply_tx,
        })
        .await
        .map_err(|_| anyhow::anyhow!("kokoro-tts worker channel closed"))?;
        reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("kokoro-tts worker dropped the reply"))?
    }
}

impl Drop for KokoroSynth {
    fn drop(&mut self) {
        // 1) Drop the sender first — this closes the mpsc and unblocks the
        //    worker's blocking_recv(), letting its loop terminate.
        drop(self.tx.take());
        // 2) Now join the worker so its ONNX resources release deterministically
        //    before this struct's destructor returns.
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
