//! # `vad-gate` — a VAD that only hears the enrolled user
//!
//! [`VoiceGate`] (`VoiceActivation`) checks every [`HOP`] of mic audio with
//! **CAM++** speaker verification: the voiced frames of the last [`WINDOW`]
//! are embedded and compared with the user's voiceprint (cosine ≥
//! `threshold`). Hops that match are speech and reach STT as the **raw
//! mic**; anyone else's speech is not speech and never reaches STT.
//!
//! A verdict needs [`MIN_FRAMES`] of voiced audio, and judges the whole
//! window, so the gate may report a short word only once all of it is in
//! ([`VoiceGate::lag_ms`]; Pulse's pre-roll covers it). A match
//! holds one extra hop so the gaps between words don't end the utterance.
//!
//! **Voice split** (feature `split`, config `split`): every hop the user is
//! heard in is split into voices (Conv-TasNet, `split`), and the voice closest
//! to the voiceprint — the most probably the user's — reaches STT instead of
//! the mix. Silence and other people cost nothing extra (~17 ms a hop); a hop
//! with the user costs a split (~220 ms of its 250 ms). The split is skipped
//! when the gate runs behind real time (the mix passes on), so it never
//! builds up a delay.
//!
//! Files: `campplus-zh-en-advanced.onnx` (fetched at build), the voiceprint JSON written
//! at enrollment ([`voiceprint`]) and, to split, `convtasnet-libri3mix-16k.onnx`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use tracing::info;

use vesper::traits::{VoiceActivation, VoiceSplit};

pub mod campplus;
pub mod filler;
#[cfg(feature = "split")]
pub mod split;
pub mod voiceprint;

use campplus::{cosine, CamPlus, RATE};

/// The audio each verdict is made on (1.5 s).
const WINDOW: usize = 24_000;
/// New audio per verdict (0.25 s).
const HOP: usize = 4_000;
/// Voiced 10 ms frames a verdict needs (0.5 s).
const MIN_FRAMES: usize = 50;
/// Running this far behind real time, the gate stops splitting until it
/// catches up.
const MAX_BEHIND_S: f64 = 0.5;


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
    /// Split voice that is not clearly the user's into voices (needs the
    /// `split` feature and its model).
    pub split: bool,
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
    #[cfg(feature = "split")]
    splitter: Option<Mutex<split::Splitter>>,
    /// Real time vs audio heard: (first chunk, samples, baseline lateness).
    pace: Mutex<(Option<Instant>, u64, f64)>,
    /// The last hop's split into voices, until taken.
    last_split: Mutex<Option<VoiceSplit>>,
    /// A hop since the last `heard_other` held a voice that is not the user's.
    other: AtomicBool,
}

impl VoiceGate {
    pub fn new(cfg: &GateConfig) -> anyhow::Result<Self> {
        let mut model = CamPlus::new(&cfg.model, cfg.num_threads as usize)?;
        let voiceprint = voiceprint::load(&vesper::model_path::expand_tilde(cfg.voiceprint.trim()), &mut model)?;
        #[cfg(feature = "split")]
        let splitter = match cfg.split.then(|| split::Splitter::new(4)) {
            Some(Ok(s)) => Some(Mutex::new(s)),
            Some(Err(e)) => {
                tracing::warn!(target: "vad_gate", "no voice split (run crates/vad-gate/export_convtasnet.py?): {e:#}");
                None
            }
            None => None,
        };
        #[cfg(feature = "split")]
        let splitting = splitter.is_some();
        #[cfg(not(feature = "split"))]
        let splitting = {
            if cfg.split {
                tracing::warn!(target: "vad_gate", "voice split asked for, but vesperd was built without it (feature `voice-split`)");
            }
            false
        };
        info!(target: "vad_gate", threshold = cfg.threshold, floor_dbfs = cfg.floor_dbfs, split = splitting, "✅ voice gate ready (CAM++) — only the enrolled voice counts as speech");
        Ok(Self {
            shared: Arc::new(Shared {
                model: Mutex::new(model),
                voiceprint,
                floor_dbfs: cfg.floor_dbfs,
                threshold: cfg.threshold,
                threshold_over_assistant: cfg.threshold_over_assistant,
                assistant_speaking: AtomicBool::new(false),
                hold: AtomicU64::new(0),
                #[cfg(feature = "split")]
                splitter,
                pace: Mutex::new((None, 0, 0.0)),
                last_split: Mutex::new(None),
                other: AtomicBool::new(false),
            }),
            buf: Mutex::new((vec![0.0; WINDOW], Vec::with_capacity(2 * HOP))),
        })
    }

    /// How late speech can be reported: a verdict judges the whole window,
    /// so a short word ("hello") may only pass once all of it is in — up to
    /// a window and a hop after it began. Pulse keeps that much audio from
    /// before the verdict, so the word reaches STT whole.
    pub fn lag_ms() -> u32 {
        ((WINDOW + HOP) * 1000 / RATE) as u32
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
    /// `n` more samples arrived: is the gate running behind real time?
    /// Lateness is measured against a baseline that creeps up (0.025 s/s),
    /// so a mic clock drifting from the wall clock never reads as falling behind.
    fn behind(&self, n: usize) -> bool {
        let mut guard = self.pace.lock().unwrap_or_else(|p| p.into_inner());
        let (t0, heard, base) = &mut *guard;
        let elapsed = t0.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
        late(heard, base, n, elapsed)
    }

    /// Whether the newest hop of `window` is the user speaking, and — when
    /// the user's voice was split out of a mix — that voice for the hop
    /// (else the mic passes on). `may_split`: the split is allowed now.
    fn verdict(&self, window: &[f32], may_split: bool) -> anyhow::Result<(bool, Option<Vec<f32>>)> {
        let mut model = self.model.lock().unwrap_or_else(|p| p.into_inner());
        let score = model.embed(window, self.floor_dbfs, MIN_FRAMES)?.map(|e| cosine(&e, &self.voiceprint));
        let threshold = if self.assistant_speaking.load(Ordering::Relaxed) { self.threshold_over_assistant } else { self.threshold };
        let present = score.is_some_and(|s| s >= threshold);
        // Every hop with a voice — the user's or someone else's — is split (to
        // be seen and recorded); only the user's voice, the one most like
        // theirs, is passed on. Not while behind real time (`may_split`).
        #[cfg(feature = "split")]
        let voice = match score {
            Some(_) if may_split && self.splitter.is_some() => self.split(&mut model, window, present)?.filter(|_| present),
            _ => None,
        };
        #[cfg(not(feature = "split"))]
        let voice: Option<Vec<f32>> = None;
        let _ = may_split;
        if score.is_some_and(|s| s < threshold) {
            self.other.store(true, Ordering::Relaxed); // a voice, not the user's
        }
        if let Some(score) = score {
            tracing::debug!(target: "vad_gate", score = format!("{score:.2}"), present, split = voice.is_some(), "gate");
        }
        let (speaking, hold) = next(present, self.hold.load(Ordering::Relaxed));
        self.hold.store(hold, Ordering::Relaxed);
        Ok((speaking, voice))
    }

    /// The window, split into voices: the hop of the voice closest to the
    /// voiceprint (`None`: no voice had enough voiced audio to tell). The
    /// hop's voices are kept for `take_split` (the user's marked if `present`).
    #[cfg(feature = "split")]
    fn split(&self, model: &mut CamPlus, window: &[f32], present: bool) -> anyhow::Result<Option<Vec<f32>>> {
        let t = Instant::now();
        let voices = self.splitter.as_ref().expect("guarded").lock().unwrap_or_else(|p| p.into_inner()).voices(window)?;
        let mut best: Option<(f32, usize)> = None;
        for (i, v) in voices.iter().enumerate() {
            if let Some(e) = model.embed(v, self.floor_dbfs, MIN_FRAMES)? {
                let s = cosine(&e, &self.voiceprint);
                if best.is_none_or(|(b, _)| s > b) {
                    best = Some((s, i));
                }
            }
        }
        tracing::debug!(target: "vad_gate", best = ?best.map(|b| format!("{:.2}", b.0)), ms = t.elapsed().as_millis() as u64, "voices split");
        let hops: Vec<Vec<f32>> = voices.iter().map(|v| v[window.len() - HOP..].to_vec()).collect();
        let levels = hops.iter().map(|h| vesper::audio::wave::rms(h)).collect();
        let user = best.map(|(_, i)| i).filter(|_| present);
        *self.last_split.lock().unwrap_or_else(|p| p.into_inner()) = Some(VoiceSplit { levels, user, hop: HOP, voices: hops });
        Ok(best.map(|(_, i)| voices[i][window.len() - HOP..].to_vec()))
    }
}

/// `n` more samples arrived `elapsed` s after the first (`heard`: samples so
/// far; `base`: the baseline lateness, creeping up 0.000 5 s a chunk): more
/// than [`MAX_BEHIND_S`] behind it?
fn late(heard: &mut u64, base: &mut f64, n: usize, elapsed: f64) -> bool {
    *heard += n as u64;
    let late = elapsed - *heard as f64 / RATE as f64;
    *base = (*base + 0.000_5).min(late);
    late - *base > MAX_BEHIND_S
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
        // Behind real time, or hops piled up: no split (only the newest may).
        let behind = self.shared.behind(chunk.len());
        let n = hops.len();
        let mut pieces = Vec::new();
        for (i, (window, hop)) in hops.into_iter().enumerate() {
            let shared = self.shared.clone();
            let may_split = !behind && i + 1 == n;
            let (speaking, voice) = tokio::task::spawn_blocking(move || shared.verdict(&window, may_split)).await??;
            let hop = voice.unwrap_or(hop);
            pieces.extend(hop.chunks(chunk.len().max(1)).map(|c| (c.to_vec(), speaking)));
        }
        Ok(pieces)
    }

    fn lag_ms(&self) -> u32 {
        Self::lag_ms()
    }

    fn assistant_speaking(&self, on: bool) {
        self.shared.assistant_speaking.store(on, Ordering::Relaxed);
    }

    fn take_split(&self) -> Option<VoiceSplit> {
        self.shared.last_split.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn behind_means_a_backlog_not_a_drifting_clock() {
        let chunk = RATE / 50; // 20 ms
        let (mut heard, mut base) = (0u64, 0.0);
        // In real time for a minute, the mic 0.1 % slow (a drifting clock).
        let mut t = 0.0;
        for _ in 0..3_000 {
            t += 0.020_02;
            assert!(!late(&mut heard, &mut base, chunk, t), "drift is no backlog (t={t:.1})");
        }
        // The gate stalls 0.8 s: the next chunk is processed that late.
        t += 0.8;
        assert!(late(&mut heard, &mut base, chunk, t), "a stall is");
    }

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
    let gate = VoiceGate::new(&GateConfig { voiceprint: var("GATE_VOICEPRINT"), model: String::new(), floor_dbfs: -45.0, threshold: 0.36, threshold_over_assistant: 0.2, num_threads: 2, split: std::env::var("GATE_SPLIT").is_ok() }).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(var("GATE_IN")).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for f in files {
        let wav = std::fs::read(&f).unwrap();
        let mut pcm = vesper::audio::i16_bytes_to_f32(&wav[44..]);
        pcm.extend(vec![0.0; WINDOW]); // silence between files
        let (mut marks, t) = (String::new(), Instant::now());
        for hop in pcm.chunks(HOP) {
            let pieces = gate.filter(hop).await.unwrap();
            marks.push(if pieces.iter().any(|p| p.1) { '█' } else { '·' });
        }
        let per_hop = t.elapsed().as_millis() as usize / pcm.len().div_ceil(HOP);
        println!("{} {marks} ({per_hop} ms a hop)", f.file_name().unwrap().to_string_lossy());
    }
}
