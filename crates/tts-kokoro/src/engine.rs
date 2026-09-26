//! [`KokoroSynth`] — the dedicated-thread Kokoro-82M TTS engine.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::thread::{self, JoinHandle};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use kokoros::tts::koko::TTSKoko;
use vesper::traits::SpeechSynth;

use crate::config::KokoroConfig;

/// Kokoro-82M's native output rate (the core resamples to the output rate).
const KOKORO_NATIVE_SR: u32 = 24_000;

/// One synthesis request handed to the worker thread.
struct Request {
    text: String,
    reply: oneshot::Sender<anyhow::Result<Vec<f32>>>,
}

/// [`SpeechSynth`] backed by Kokoro-82M ONNX, running on a dedicated OS thread
/// (`kokoro-tts`) so Tokio workers are never blocked by inference. Dropping it
/// closes the queue and joins the thread.
pub struct KokoroSynth {
    // Option so Drop can release the sender (which stops the worker) before
    // joining it.
    tx: Option<mpsc::Sender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl KokoroSynth {
    /// Load the model on the worker thread and wait for it: load failures are
    /// returned here, never discovered on the first sentence.
    pub fn spawn(cfg: KokoroConfig) -> anyhow::Result<Self> {
        // Resolving first guarantees upstream never takes its runtime-download path.
        let model = vesper::resolve_model!("kokoro/kokoro-v1.0.onnx", Some(&cfg.model_path))?;
        let voices = vesper::resolve_model!("kokoro/voices-v1.0.bin", Some(&cfg.voices_path))?;
        let (tx, rx) = mpsc::channel::<Request>(cfg.request_queue_capacity.max(1));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<anyhow::Result<()>>();

        let worker = thread::Builder::new().name("kokoro-tts".into()).spawn(move || {
            let loaded = catch_unwind(AssertUnwindSafe(|| {
                let rt = tokio::runtime::Builder::new_current_thread().build()?;
                anyhow::Ok(rt.block_on(TTSKoko::new(&model.to_string_lossy(), &voices.to_string_lossy())))
            }));
            let koko = match loaded {
                Ok(Ok(k)) => k,
                Ok(Err(e)) => return drop(ready_tx.send(Err(e))),
                Err(_) => return drop(ready_tx.send(Err(anyhow::anyhow!("kokoro model failed to load (panicked)")))),
            };
            let _ = ready_tx.send(Ok(()));
            info!(target: "kokoro", voice = %cfg.voice, lang = %cfg.lang, "🧠 kokoro-tts worker online");
            serve(koko, rx, &cfg);
        })?;

        ready_rx.recv().map_err(|_| anyhow::anyhow!("kokoro worker exited during load"))??;
        Ok(Self { tx: Some(tx), worker: Some(worker) })
    }
}

fn serve(koko: TTSKoko, mut rx: mpsc::Receiver<Request>, cfg: &KokoroConfig) {
    while let Some(req) = rx.blocking_recv() {
        let result = catch_unwind(AssertUnwindSafe(|| {
            koko.tts_raw_audio(&req.text, &cfg.lang, &cfg.voice, cfg.speed, cfg.initial_silence, None, None, None)
        }))
        .map_err(|_| anyhow::anyhow!("kokoro synthesis panicked"))
        .and_then(|r| r.map_err(|e| anyhow::anyhow!("kokoro tts_raw_audio: {e}")));
        if let Err(e) = &result {
            warn!(target: "kokoro", "synthesis error: {e:#}");
        }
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
        let (reply, rx) = oneshot::channel();
        let tx = self.tx.as_ref().ok_or_else(|| anyhow::anyhow!("kokoro-tts already shut down"))?;
        tx.send(Request { text: text.to_string(), reply })
            .await
            .map_err(|_| anyhow::anyhow!("kokoro-tts worker channel closed"))?;
        rx.await.map_err(|_| anyhow::anyhow!("kokoro-tts worker dropped the reply"))?
    }

    fn sample_rate_hz(&self) -> u32 {
        KOKORO_NATIVE_SR
    }
}

impl Drop for KokoroSynth {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
