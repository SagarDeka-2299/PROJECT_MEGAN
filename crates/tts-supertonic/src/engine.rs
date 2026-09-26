//! [`SupertonicSynth`] — the dedicated-thread Supertonic 3 TTS engine.

use std::thread::{self, JoinHandle};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use vesper::traits::SpeechSynth;

use crate::config::SupertonicConfig;
use crate::helper::{load_text_to_speech, load_voice_style, Style, TextToSpeech};

/// Native output rate of Supertonic (the core resamples to the output rate).
const SUPERTONIC_NATIVE_SR: u32 = 44_100;

/// One synthesis request handed to the worker thread.
struct Request {
    text: String,
    reply: oneshot::Sender<anyhow::Result<Vec<f32>>>,
}

/// Worker-owned state. Lives on the dedicated `supertonic-tts` thread.
struct Worker {
    tts: TextToSpeech,
    style: Style,
    lang: String,
    total_step: usize,
    speed: f32,
    chunk_silence_secs: f32,
}

impl Worker {
    fn synthesize(&mut self, text: &str) -> anyhow::Result<Vec<f32>> {
        let (wav, _dur) = self.tts.call(
            text,
            &self.lang,
            &self.style,
            self.total_step,
            self.speed,
            self.chunk_silence_secs,
        )?;
        Ok(wav)
    }

    fn run(mut self, mut rx: mpsc::Receiver<Request>) {
        info!(target: "supertonic", "🧠 supertonic-tts worker online");
        // tokio::mpsc::Receiver exposes blocking_recv() for use from non-async
        // threads — exactly what we want here.
        while let Some(req) = rx.blocking_recv() {
            let result = self.synthesize(&req.text);
            if let Err(e) = &result {
                warn!(target: "supertonic", "synthesis error: {e:#}");
            }
            // If the awaiting caller dropped its receiver (e.g. cancelled), the
            // send fails — that's fine, we just discard the result.
            let _ = req.reply.send(result);
        }
        info!(target: "supertonic", "🔇 supertonic-tts worker exiting");
    }
}

/// Plug-and-play [`SpeechSynth`] backed by Supertonic 3 ONNX models.
///
/// Models load on the constructing thread (so load errors surface
/// synchronously) and are then moved onto a dedicated OS thread named
/// `supertonic-tts`. The async [`SpeechSynth::synthesize`] method dispatches
/// work to that thread over a bounded channel, so Tokio worker threads are
/// never blocked by ONNX inference.
///
/// On drop, the channel closes, the worker exits its loop, and the thread is
/// joined.
pub struct SupertonicSynth {
    // Option so Drop can take + drop it *before* joining the worker — closing
    // the channel is what tells the worker to exit, so we must release this
    // sender first or the join would deadlock.
    tx: Option<mpsc::Sender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl SupertonicSynth {
    /// Convenience constructor used by the vesper-cli orchestrator. Picks a
    /// bundled preset by name or accepts a
    /// user-supplied JSON style descriptor via [`VoiceSelection::Custom`].
    /// Raw audio in `Custom` is rejected with a clear error.
    pub fn spawn_with_voice(
        voice: crate::voice::VoiceSelection,
        speed: f32,
    ) -> anyhow::Result<Self> {
        let voice_path = voice.resolve()?;
        let cfg = SupertonicConfig {
            // Empty → the build-provisioned model files.
            onnx_dir: std::path::PathBuf::new(),
            voice_style_paths: vec![voice_path],
            lang: "en".into(),
            total_step: 8,
            speed: if speed > 0.0 { speed } else { 1.05 },
            chunk_silence_secs: 0.3,
            request_queue_capacity: 8,
            verbose_voice_load: false,
        };
        Self::spawn(cfg)
    }

    /// Load the ONNX models and start the worker thread.
    ///
    /// # Errors
    ///
    /// Returns an error if any ONNX session or voice-style JSON fails to load. These failures surface synchronously on
    /// the calling thread — the worker is only spawned after a successful load.
    pub fn spawn(cfg: SupertonicConfig) -> anyhow::Result<Self> {
        info!(target: "supertonic", onnx_dir = %cfg.onnx_dir.display(),
              voice_styles = ?cfg.voice_style_paths, "🛠️ Supertonic spawn starting");
        let onnx_dir = crate::models::onnx_dir(&cfg.onnx_dir)?.to_string_lossy().into_owned();
        info!(target: "supertonic", %onnx_dir, "Supertonic loading ONNX sessions");
        let tts = load_text_to_speech(&onnx_dir, /* use_gpu */ false)
            .map_err(|e| {
                tracing::error!(target: "supertonic", "load_text_to_speech failed: {e:#}");
                e
            })?;
        info!(target: "supertonic", sr = tts.sample_rate, "Supertonic ONNX sessions loaded");

        anyhow::ensure!(
            tts.sample_rate as u32 == SUPERTONIC_NATIVE_SR,
            "expected Supertonic native sample rate {SUPERTONIC_NATIVE_SR}, got {}",
            tts.sample_rate,
        );

        // Caller-supplied voice styles, else the bundled F1 preset.
        let voice_paths: Vec<String> = if cfg.voice_style_paths.is_empty() {
            vec![crate::models::voice_style_path("F1")?
                .to_string_lossy()
                .into_owned()]
        } else {
            cfg.voice_style_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        };
        info!(target: "supertonic", voices = ?voice_paths, "Supertonic loading voice style");
        let style = load_voice_style(&voice_paths, cfg.verbose_voice_load)
            .map_err(|e| {
                tracing::error!(target: "supertonic", "load_voice_style failed: {e:#}");
                e
            })?;
        info!(target: "supertonic", "Supertonic voice style loaded");

        let worker_state = Worker {
            tts,
            style,
            lang: cfg.lang.clone(),
            total_step: cfg.total_step,
            speed: cfg.speed,
            chunk_silence_secs: cfg.chunk_silence_secs,
        };

        let (tx, rx) = mpsc::channel::<Request>(cfg.request_queue_capacity);

        let worker = thread::Builder::new()
            .name("supertonic-tts".into())
            .spawn(move || worker_state.run(rx))?;

        Ok(Self { tx: Some(tx), worker: Some(worker) })
    }
}

#[async_trait]
impl SpeechSynth for SupertonicSynth {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("supertonic-tts already shut down"))?;
        tx.send(Request { text: text.to_string(), reply: reply_tx })
            .await
            .map_err(|_| anyhow::anyhow!("supertonic-tts worker channel closed"))?;
        reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("supertonic-tts worker dropped the reply"))?
    }

    fn sample_rate_hz(&self) -> u32 {
        SUPERTONIC_NATIVE_SR
    }
}

impl Drop for SupertonicSynth {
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
