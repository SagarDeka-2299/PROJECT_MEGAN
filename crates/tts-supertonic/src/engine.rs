//! [`SupertonicSynth`] — the dedicated-thread Supertonic 3 TTS engine.

use std::thread::{self, JoinHandle};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use vesper::traits::SpeechSynth;

use crate::config::SupertonicConfig;
use crate::helper::{load_text_to_speech, load_voice_style, Style, TextToSpeech};
use crate::resample::Resampler;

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
    resampler: Resampler,
    lang: String,
    total_step: usize,
    speed: f32,
    chunk_silence_secs: f32,
}

impl Worker {
    fn synthesize(&mut self, text: &str) -> anyhow::Result<Vec<f32>> {
        let (wav_44k, _dur) = self.tts.call(
            text,
            &self.lang,
            &self.style,
            self.total_step,
            self.speed,
            self.chunk_silence_secs,
        )?;
        self.resampler.process(&wav_44k)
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

fn has_supertonic_files(dir: &std::path::Path) -> bool {
    if dir.as_os_str().is_empty() { return false; }
    for f in [
        "duration_predictor.onnx",
        "text_encoder.onnx",
        "vector_estimator.onnx",
        "vocoder.onnx",
        "tts.json",
        "unicode_indexer.json",
    ] {
        if !dir.join(f).exists() { return false; }
    }
    true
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
    target_sample_rate_hz: u32,
    worker: Option<JoinHandle<()>>,
}

impl SupertonicSynth {
    /// Convenience constructor used by the vesper-cli orchestrator. Picks a
    /// preset by name (extracted from the embedded blob set) or accepts a
    /// user-supplied JSON style descriptor via [`VoiceSelection::Custom`].
    /// Raw audio in `Custom` is rejected with a clear error.
    pub fn spawn_with_voice(
        voice: crate::voice::VoiceSelection,
        speed: f32,
    ) -> anyhow::Result<Self> {
        let voice_path = voice.resolve()?;
        let cfg = SupertonicConfig {
            // Empty `onnx_dir` → engine extracts the binary-embedded model
            // files to the cache dir on first use.
            onnx_dir: std::path::PathBuf::new(),
            voice_style_paths: vec![voice_path],
            lang: "en".into(),
            total_step: 8,
            speed: if speed > 0.0 { speed } else { 1.05 },
            chunk_silence_secs: 0.3,
            target_sample_rate_hz: 16_000,
            request_queue_capacity: 8,
            verbose_voice_load: false,
        };
        Self::spawn(cfg)
    }

    /// Load the ONNX models and start the worker thread.
    ///
    /// # Errors
    ///
    /// Returns an error if any ONNX session, voice-style JSON, or the
    /// resampler fail to initialise. These failures surface synchronously on
    /// the calling thread — the worker is only spawned after a successful load.
    pub fn spawn(cfg: SupertonicConfig) -> anyhow::Result<Self> {
        info!(target: "supertonic", onnx_dir = %cfg.onnx_dir.display(),
              voice_styles = ?cfg.voice_style_paths, "🛠️ Supertonic spawn starting");
        // Resolve the ONNX directory: prefer cfg.onnx_dir if it has the expected
        // files, otherwise extract the binary-embedded blobs to the cache dir.
        let onnx_dir_pathbuf = if has_supertonic_files(&cfg.onnx_dir) {
            cfg.onnx_dir.clone()
        } else {
            crate::embedded::extract()?
        };
        let onnx_dir = onnx_dir_pathbuf.to_string_lossy().into_owned();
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

        // Resolve voice styles: caller-supplied if any, else fall back to the
        // embedded F1.json preset extracted into the cache dir.
        let voice_paths: Vec<String> = if cfg.voice_style_paths.is_empty() {
            vec![crate::embedded::default_voice_style_path()?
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

        let resampler = Resampler::new(SUPERTONIC_NATIVE_SR, cfg.target_sample_rate_hz)?;

        let worker_state = Worker {
            tts,
            style,
            resampler,
            lang: cfg.lang.clone(),
            total_step: cfg.total_step,
            speed: cfg.speed,
            chunk_silence_secs: cfg.chunk_silence_secs,
        };

        let (tx, rx) = mpsc::channel::<Request>(cfg.request_queue_capacity);

        let worker = thread::Builder::new()
            .name("supertonic-tts".into())
            .spawn(move || worker_state.run(rx))?;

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
