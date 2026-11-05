//! # `vad-gate` — a VAD that only hears the enrolled user
//!
//! [`VoiceGate`] (`VoiceActivation`) checks every [`HOP`] of mic audio with
//! **CAM++** speaker verification: the voiced frames of the last [`WINDOW`]
//! are embedded and compared with the user's voiceprint (cosine ≥
//! `threshold`). Hops that match are speech; anyone else's speech is not
//! speech and never reaches STT.
//!
//! A verdict needs [`MIN_FRAMES`] of voiced audio, and judges the whole
//! window, so the gate may report a word late (Pulse's pre-roll covers it). A match
//! holds one extra hop so the gaps between words don't end the utterance.
//!
//! The audio itself passes on as it came: what cleans it is [`isolate`], in
//! front of the gate, so the gate judges the isolated voice.
//!
//! Files: `campplus-zh-en-advanced.onnx` (fetched at build) and the voiceprint
//! JSON written at enrollment ([`voiceprint`]).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tracing::info;

use vesper::traits::VoiceActivation;

pub mod campplus;
pub mod filler;
pub mod isolate;
pub mod voiceprint;

use campplus::{cosine, CamPlus, RATE};
pub use isolate::Isolated;

/// The audio each verdict is made on (1.5 s).
const WINDOW: usize = 24_000;
/// New audio per verdict (0.25 s).
const HOP: usize = 4_000;
/// Voiced 10 ms frames a verdict needs (0.5 s).
const MIN_FRAMES: usize = 50;

#[derive(Debug, Clone)]
pub struct GateConfig {
    /// The voiceprint JSON (`~` allowed).
    pub voiceprint: String,
    /// Model path override (empty: `campplus-zh-en-advanced.onnx` in the models dir).
    pub model: String,
    /// Frames quieter than this (dBFS) are not voice.
    pub floor_dbfs: f32,
    /// Cosine similarity to the voiceprint that counts as the user…
    pub threshold: f32,
    /// …and while the assistant speaks (the user's voice is then mixed with
    /// the assistant's own, so it scores lower).
    pub threshold_over_assistant: f32,
    pub num_threads: u32,
}

pub struct VoiceGate {
    shared: Arc<Shared>,
    /// The last WINDOW samples and the samples since the last verdict.
    buf: Mutex<(Vec<f32>, Vec<f32>)>,
}

struct Shared {
    model: Mutex<CamPlus>,
    voiceprint: Vec<f32>,
    floor_dbfs: f32,
    threshold: f32,
    threshold_over_assistant: f32,
    assistant_speaking: AtomicBool,
    /// Hops the current "speaking" still holds for.
    hold: AtomicU64,
    /// A hop since the last `heard_other` held a voice that is not the user's.
    other: AtomicBool,
}

impl VoiceGate {
    pub fn new(cfg: &GateConfig) -> anyhow::Result<Self> {
        let mut model = CamPlus::new(&cfg.model, cfg.num_threads as usize)?;
        let voiceprint = voiceprint::load(&vesper::model_path::expand_tilde(cfg.voiceprint.trim()), &mut model)?;
        info!(target: "vad_gate", threshold = cfg.threshold, floor_dbfs = cfg.floor_dbfs, "✅ voice gate ready (CAM++) — only the enrolled voice counts as speech");
        Ok(Self {
            shared: Arc::new(Shared {
                model: Mutex::new(model),
                voiceprint,
                floor_dbfs: cfg.floor_dbfs,
                threshold: cfg.threshold,
                threshold_over_assistant: cfg.threshold_over_assistant,
                assistant_speaking: AtomicBool::new(false),
                hold: AtomicU64::new(0),
                other: AtomicBool::new(false),
            }),
            buf: Mutex::new((vec![0.0; WINDOW], Vec::with_capacity(2 * HOP))),
        })
    }

    /// `(window, hop)` for every whole hop in `fresh` (the window slides along).
    fn windows(window: &mut Vec<f32>, fresh: &mut Vec<f32>) -> Vec<(Vec<f32>, Vec<f32>)> {
        let mut out = Vec::new();
        while fresh.len() >= HOP {
            let hop: Vec<f32> = fresh.drain(..HOP).collect();
            window.drain(..HOP);
            window.extend_from_slice(&hop);
            out.push((window.clone(), hop));
        }
        out
    }
}

impl Shared {
    /// Whether the newest hop of `window` is the user speaking.
    fn verdict(&self, window: &[f32]) -> anyhow::Result<bool> {
        let mut model = self.model.lock().unwrap_or_else(|p| p.into_inner());
        let score = model.embed(window, self.floor_dbfs, MIN_FRAMES)?.map(|e| cosine(&e, &self.voiceprint));
        let threshold = if self.assistant_speaking.load(Ordering::Relaxed) { self.threshold_over_assistant } else { self.threshold };
        let present = score.is_some_and(|s| s >= threshold);
        if score.is_some_and(|s| s < threshold) {
            self.other.store(true, Ordering::Relaxed); // a voice, not the user's
        }
        if let Some(score) = score {
            tracing::debug!(target: "vad_gate", score = format!("{score:.2}"), present, "gate");
        }
        let (speaking, hold) = next(present, self.hold.load(Ordering::Relaxed));
        self.hold.store(hold, Ordering::Relaxed);
        Ok(speaking)
    }
}

/// A hop with the voice speaks and arms one hop of hold; a hop without it
/// spends the hold first.
fn next(present: bool, hold: u64) -> (bool, u64) {
    match (present, hold) {
        (true, _) => (true, 1),
        (false, 0) => (false, 0),
        (false, h) => (true, h - 1),
    }
}

#[async_trait]
impl VoiceActivation for VoiceGate {
    async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool> {
        Ok(self.filter(chunk).await?.iter().any(|(_, speaking)| *speaking))
    }

    fn heard_other(&self) -> bool {
        self.shared.other.swap(false, Ordering::Relaxed)
    }

    /// The mic, a hop at a time (cut back into `chunk`-sized pieces), each
    /// marked with its hop's verdict.
    async fn filter(&self, chunk: &[f32]) -> anyhow::Result<Vec<(Vec<f32>, bool)>> {
        let hops = {
            let mut guard = self.buf.lock().unwrap_or_else(|p| p.into_inner());
            let (window, fresh) = &mut *guard;
            fresh.extend_from_slice(chunk);
            Self::windows(window, fresh)
        };
        let mut pieces = Vec::new();
        for (window, hop) in hops {
            let shared = self.shared.clone();
            let speaking = tokio::task::spawn_blocking(move || shared.verdict(&window)).await??;
            pieces.extend(hop.chunks(chunk.len().max(1)).map(|c| (c.to_vec(), speaking)));
        }
        Ok(pieces)
    }

    fn report_ms(&self) -> u32 {
        (HOP * 1000 / RATE) as u32
    }

    fn assistant_speaking(&self, on: bool) {
        self.shared.assistant_speaking.store(on, Ordering::Relaxed);
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_holds_one_extra_hop() {
        let mut hold = 0;
        let mut said = Vec::new();
        for present in [true, false, false, true, true, false, false] {
            let (speaking, h) = next(present, hold);
            hold = h;
            said.push(speaking);
        }
        assert_eq!(said, [true, true, false, true, true, true, false], "one gap hop is bridged, two end it");
    }

    #[test]
    fn every_sample_goes_out_once_in_order() {
        let (mut window, mut fresh) = (vec![0.0; WINDOW], Vec::new());
        let mut hops = Vec::new();
        for i in 0..30 {
            fresh.extend((0..480).map(|j| (i * 480 + j) as f32));
            for (w, hop) in VoiceGate::windows(&mut window, &mut fresh) {
                assert_eq!((w.len(), &w[WINDOW - HOP..]), (WINDOW, &hop[..]), "a window ends with its hop");
                hops.push(hop);
            }
        }
        let out: Vec<f32> = hops.concat();
        assert_eq!(out.len(), 3 * HOP, "14 400 samples make 3 whole hops");
        assert!(out.iter().enumerate().all(|(i, v)| *v == i as f32));
        assert_eq!(fresh.len(), 14_400 - 3 * HOP);
    }

    #[test]
    fn levels_in_dbfs() {
        assert!((campplus::dbfs(&[1.0; 100]) - 0.0).abs() < 1e-3);
        assert!((campplus::dbfs(&[0.1; 100]) + 20.0).abs() < 1e-3);
    }
}


/// What the gate passes from a folder of 16 kHz WAVs (one after another, as
/// one stream): `GATE_IN`, `GATE_VOICEPRINT`.
/// `cargo test -p vad-gate gate_a_folder -- --ignored --nocapture`
#[cfg(test)]
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn gate_a_folder() {
    let var = |k| std::env::var(k).unwrap();
    let gate = VoiceGate::new(&GateConfig { voiceprint: var("GATE_VOICEPRINT"), model: String::new(), floor_dbfs: -45.0, threshold: 0.36, threshold_over_assistant: 0.2, num_threads: 2 }).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(var("GATE_IN")).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for f in files {
        let wav = std::fs::read(&f).unwrap();
        let mut pcm = vesper::audio::i16_bytes_to_f32(&wav[44..]);
        pcm.extend(vec![0.0; WINDOW]); // silence between files
        let (mut marks, t) = (String::new(), std::time::Instant::now());
        for hop in pcm.chunks(HOP) {
            let pieces = gate.filter(hop).await.unwrap();
            marks.push(if pieces.iter().any(|p| p.1) { '█' } else { '·' });
        }
        let per_hop = t.elapsed().as_millis() as usize / pcm.len().div_ceil(HOP);
        println!("{} {marks} ({per_hop} ms a hop)", f.file_name().unwrap().to_string_lossy());
    }
}
