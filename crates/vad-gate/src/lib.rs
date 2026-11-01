//! # `vad-gate` — a VAD that only hears the enrolled user
//!
//! [`VoiceGate`] (`VoiceActivation`) checks every [`HOP`] of mic audio with
//! **CAM++** speaker verification: the voiced frames of the last [`WINDOW`]
//! are embedded and compared with the user's voiceprint (cosine ≥
//! `threshold`). Hops that match are speech; anyone else's speech is not
//! speech and never reaches STT.
//!
//! A verdict needs [`MIN_FRAMES`] of voiced audio, and judges the whole
//! window, so the gate may report a short word only once all of it is in
//! ([`VoiceGate::lag_ms`]; Pulse's pre-roll covers it). A match
//! holds one extra hop so the gaps between words don't end the utterance.
//!
//! **Voice split** (feature `split`, config `split`), as the voice lab's live
//! split does it: every [`SPLIT_HOP`] of the mic, heard or silent, is split into
//! 3 voices (Conv-TasNet, `split`) with the [`SPLIT_CONTEXT`] before it, each
//! voice following its track by the whole overlap. The track that sounds most
//! like the voiceprint over everything it has held so far is the user's: it is
//! all that reaches STT (the mic never does), with what is left of other voices
//! suppressed (Hush). Without a splitter, hops pass on as the mic. Verdicts stay a [`HOP`] apart: audio
//! goes out one hop late, once its split is done. A split is never skipped: a
//! gate that runs late catches up.
//!
//! Files: `campplus-zh-en-advanced.onnx` (fetched at build), the voiceprint JSON written
//! at enrollment ([`voiceprint`]) and, to split, `convtasnet-libri3mix-16k.onnx`
//! and `hush-weights.bin` (fetched at build).

#[cfg(feature = "split")]
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tracing::info;

use vesper::traits::VoiceActivation;
#[cfg(feature = "split")]
use vesper::traits::VoiceSplit;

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
/// New audio per split (0.5 s): two hops.
#[cfg_attr(not(feature = "split"), allow(dead_code))]
const SPLIT_HOP: usize = 2 * HOP;
/// Earlier audio each split has with it, and its tracks are followed by (1.5 s).
#[cfg_attr(not(feature = "split"), allow(dead_code))]
const SPLIT_CONTEXT: usize = 24_000;
/// The newest audio of the user's voice Hush cleans each split (it costs
/// about 1/8 of it on CPUs without AVX2).
#[cfg_attr(not(feature = "split"), allow(dead_code))]
const HUSH_CONTEXT: usize = SPLIT_HOP + 800;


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
    /// Suppress background voices in the user's split voice (Hush).
    pub hush: bool,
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
    /// Cleans the user's split voice (`None`: it passes on as split).
    #[cfg(feature = "split")]
    hush: Option<split::Hush>,
    /// The split so far.
    #[cfg(feature = "split")]
    split: Mutex<SplitState>,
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
        let hush = splitter.as_ref().filter(|_| cfg.hush).and_then(|_| {
            split::Hush::new().map_err(|e| tracing::warn!(target: "vad_gate", "no background-voice suppression (Hush): {e:#}")).ok()
        });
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
                #[cfg(feature = "split")]
                hush,
                other: AtomicBool::new(false),
                #[cfg(feature = "split")]
                split: Mutex::default(),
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
    /// Whether the newest hop of `window` is the user speaking, and the audio
    /// to pass on now (`None`: none yet). `hop`: the window's newest hop.
    fn verdict(&self, window: &[f32], hop: Vec<f32>) -> anyhow::Result<(bool, Option<Vec<f32>>)> {
        let mut model = self.model.lock().unwrap_or_else(|p| p.into_inner());
        let score = model.embed(window, self.floor_dbfs, MIN_FRAMES)?.map(|e| cosine(&e, &self.voiceprint));
        let threshold = if self.assistant_speaking.load(Ordering::Relaxed) { self.threshold_over_assistant } else { self.threshold };
        let present = score.is_some_and(|s| s >= threshold);
        #[cfg(feature = "split")]
        let audio = if self.splitter.is_some() { self.split_hop(&mut model, hop, present)? } else { Some(hop) };
        #[cfg(not(feature = "split"))]
        let audio = Some(hop);
        if score.is_some_and(|s| s < threshold) {
            self.other.store(true, Ordering::Relaxed); // a voice, not the user's
        }
        if let Some(score) = score {
            tracing::debug!(target: "vad_gate", score = format!("{score:.2}"), present, "gate");
        }
        let (speaking, hold) = next(present, self.hold.load(Ordering::Relaxed));
        self.hold.store(hold, Ordering::Relaxed);
        Ok((speaking, audio))
    }

    /// One more hop for the splitter; the oldest hop of the user's voice goes
    /// out (the mic never does).
    #[cfg(feature = "split")]
    fn split_hop(&self, model: &mut CamPlus, hop: Vec<f32>, present: bool) -> anyhow::Result<Option<Vec<f32>>> {
        let mut guard = self.split.lock().unwrap_or_else(|p| p.into_inner());
        let s = &mut *guard;
        s.fresh.extend_from_slice(&hop);
        if s.fresh.len() >= SPLIT_HOP {
            self.split(model, s, present)?;
        }
        Ok(s.ready.pop_front())
    }

    /// Splits the waiting hops, with the audio before them, into voices: each
    /// voice's part is kept for `take_split`, the hops for `split_hop`.
    #[cfg(feature = "split")]
    fn split(&self, model: &mut CamPlus, s: &mut SplitState, present: bool) -> anyhow::Result<()> {
        let t = std::time::Instant::now();
        let fresh = std::mem::take(&mut s.fresh);
        let window = [s.history.as_slice(), &fresh].concat();
        let context = s.history.len();
        s.history = window[window.len().saturating_sub(SPLIT_CONTEXT)..].to_vec();
        let voices = self.splitter.as_ref().expect("guarded").lock().unwrap_or_else(|p| p.into_inner()).voices(&window)?;
        // The same voice stays on the same track from split to split.
        let order = s.tracks.follow(&voices, context);
        let voices: Vec<Vec<f32>> = order.iter().map(|&j| voices[j].clone()).collect();
        for (k, v) in voices.iter().enumerate() {
            if let Some(e) = model.embed(v, self.floor_dbfs, MIN_FRAMES)? {
                s.tracks.heard(k, &e);
            }
        }
        let best = s.tracks.closest(&self.voiceprint);
        let parts: Vec<Vec<f32>> = voices.iter().map(|v| v[context..].to_vec()).collect();
        let levels = parts.iter().map(|h| vesper::audio::wave::rms(h)).collect();
        // Only the user's voice goes on: only it is cleaned. Before any track
        // has enough voice to tell whose it is, the loudest is the best guess.
        let you = best.unwrap_or_else(|| (0..parts.len()).max_by(|&a, &b| campplus::dbfs(&parts[a]).total_cmp(&campplus::dbfs(&parts[b]))).unwrap_or(0));
        let voice = match &self.hush {
            Some(hush) if campplus::dbfs(&parts[you]) >= self.floor_dbfs => hush.clean(&voices[you][window.len().saturating_sub(HUSH_CONTEXT)..], SPLIT_HOP)?,
            _ => parts[you].clone(),
        };
        tracing::debug!(target: "vad_gate", best = ?best, ms = t.elapsed().as_millis() as u64, "voices split");
        s.splits.push_back(VoiceSplit { levels, user: best.filter(|_| present), at: s.done, hop: fresh.len(), voices: parts });
        s.done += fresh.len() as u64;
        s.ready.extend(voice.chunks(HOP).map(<[f32]>::to_vec));
        Ok(())
    }
}

/// The split so far.
#[cfg(feature = "split")]
#[derive(Default)]
struct SplitState {
    /// The [`SPLIT_CONTEXT`] of the mic before `fresh`.
    history: Vec<f32>,
    /// Hops waiting to be split.
    fresh: Vec<f32>,
    /// Samples split so far.
    done: u64,
    tracks: Tracks,
    /// Hops of the user's voice not passed on yet.
    ready: VecDeque<Vec<f32>>,
    /// The splits, until taken.
    splits: VecDeque<VoiceSplit>,
}

/// The voice tracks, as the voice lab's live split keeps them: each one's
/// newest [`SPLIT_CONTEXT`], and who it has sounded like so far (the sum of its
/// speaker embeddings). The splitter lists the voices of each window in any
/// order: the order whose overlap with the tracks matches best wins.
#[cfg_attr(not(feature = "split"), allow(dead_code))]
#[derive(Default)]
struct Tracks {
    tails: Vec<Vec<f32>>,
    who: Vec<Vec<f32>>,
}

#[cfg_attr(not(feature = "split"), allow(dead_code))]
impl Tracks {
    /// For each track, which of `voices` (a window, its first `context`
    /// samples heard before) continues it; the tracks then hold the rest.
    fn follow(&mut self, voices: &[Vec<f32>], context: usize) -> Vec<usize> {
        let order = if self.tails.len() == voices.len() && context > 0 {
            let sim: Vec<Vec<f32>> = self.tails.iter().map(|t| {
                let m = context.min(t.len());
                voices.iter().map(|v| cosine_pcm(&t[t.len() - m..], &v[context - m..context])).collect()
            }).collect();
            orders(voices.len()).into_iter().max_by(|p, q| score(&sim, p).total_cmp(&score(&sim, q))).unwrap_or_default()
        } else {
            (0..voices.len()).collect() // nothing to follow: as listed
        };
        self.tails.resize(voices.len(), Vec::new());
        self.who.resize(voices.len(), Vec::new());
        for (t, &j) in self.tails.iter_mut().zip(&order) {
            t.extend_from_slice(&voices[j][context..]);
            t.drain(..t.len().saturating_sub(SPLIT_CONTEXT));
        }
        order
    }

    /// Track `k` sounded like `embedding` in this window.
    fn heard(&mut self, k: usize, embedding: &[f32]) {
        let who = &mut self.who[k];
        who.resize(embedding.len(), 0.0);
        let norm = embedding.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
        who.iter_mut().zip(embedding).for_each(|(w, e)| *w += e / norm);
    }

    /// The track that has sounded most like `voiceprint` so far.
    // ponytail: never forgets, like the lab's whole-track score; a swap of voices mid-call stays wrong
    fn closest(&self, voiceprint: &[f32]) -> Option<usize> {
        let like = |w: &Vec<f32>| cosine(w, voiceprint) / w.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9); // a sum: its length is not its likeness
        self.who.iter().enumerate().filter(|(_, w)| !w.is_empty()).map(|(k, w)| (k, like(w))).max_by(|a, b| a.1.total_cmp(&b.1)).map(|b| b.0)
    }
}

/// How well `order` keeps the voices on their tracks.
#[cfg_attr(not(feature = "split"), allow(dead_code))]
fn score(sim: &[Vec<f32>], order: &[usize]) -> f32 {
    order.iter().enumerate().map(|(k, &j)| sim[k][j]).sum()
}

/// Every order of `n` voices.
#[cfg_attr(not(feature = "split"), allow(dead_code))]
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    orders(n - 1).into_iter().flat_map(|o| (0..n).map(move |i| { let mut o = o.clone(); o.insert(i, n - 1); o })).collect()
}

#[cfg_attr(not(feature = "split"), allow(dead_code))]
fn cosine_pcm(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let n = (a.iter().map(|x| x * x).sum::<f32>() * b.iter().map(|y| y * y).sum::<f32>()).sqrt();
    if n > 1e-9 { dot / n } else { 0.0 }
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
            let (speaking, audio) = tokio::task::spawn_blocking(move || shared.verdict(&window, hop)).await??;
            pieces.extend(audio.iter().flat_map(|a| a.chunks(chunk.len().max(1))).map(|c| (c.to_vec(), speaking)));
        }
        Ok(pieces)
    }

    fn lag_ms(&self) -> u32 {
        Self::lag_ms()
    }

    fn assistant_speaking(&self, on: bool) {
        self.shared.assistant_speaking.store(on, Ordering::Relaxed);
    }

    #[cfg(feature = "split")]
    fn take_split(&self) -> Option<VoiceSplit> {
        self.shared.split.lock().unwrap_or_else(|p| p.into_inner()).splits.pop_front()
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three made-up voices over time; each window lists them shuffled.
    #[test]
    fn each_voice_stays_on_its_own_track() {
        let voice = |k: usize, at: usize| ((at as f32) * (0.01 + 0.013 * k as f32)).sin() * (1.0 + k as f32);
        let window = |end: usize, context: usize, order: [usize; 3]| order.map(|k| (end - context - SPLIT_HOP..end).map(|i| voice(k, i)).collect::<Vec<f32>>()).to_vec();
        let mut tracks = Tracks::default();
        assert_eq!(tracks.follow(&window(SPLIT_HOP, 0, [0, 1, 2]), 0), [0, 1, 2], "the first window as listed");
        // Next split, listed as voices 2, 0, 1: track 0 must take entry 1 (voice 0), and so on.
        assert_eq!(tracks.follow(&window(2 * SPLIT_HOP, SPLIT_HOP, [2, 0, 1]), SPLIT_HOP), [1, 2, 0], "a short history is compared whole");
        assert_eq!(tracks.follow(&window(3 * SPLIT_HOP, 2 * SPLIT_HOP, [1, 2, 0]), 2 * SPLIT_HOP), [2, 0, 1]);
        for end in 4..8 {
            assert_eq!(tracks.follow(&window(end * SPLIT_HOP, SPLIT_CONTEXT, [2, 1, 0]), SPLIT_CONTEXT), [2, 1, 0]);
            assert_eq!(tracks.tails[0].len(), SPLIT_CONTEXT.min(end * SPLIT_HOP), "a track holds its newest context");
        }
        assert_eq!(orders(3).len(), 6);
    }

    /// The choice is made on all a track has held: one window that sounds
    /// like someone else does not move it.
    #[test]
    fn the_users_track_stays_chosen() {
        let me = [1.0, 0.0];
        let mut tracks = Tracks::default();
        tracks.follow(&[vec![0.0; 10], vec![0.0; 10]], 0);
        assert_eq!(tracks.closest(&me), None, "nothing heard yet");
        for _ in 0..4 {
            tracks.heard(0, &[1.0, 0.1]);
            tracks.heard(1, &[0.1, 1.0]);
        }
        assert_eq!(tracks.closest(&me), Some(0));
        tracks.heard(0, &[0.0, 1.0]);
        tracks.heard(1, &[1.0, 0.0]);
        assert_eq!(tracks.closest(&me), Some(0));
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
    let gate = VoiceGate::new(&GateConfig { voiceprint: var("GATE_VOICEPRINT"), model: String::new(), floor_dbfs: -45.0, threshold: 0.36, threshold_over_assistant: 0.2, num_threads: 2, split: std::env::var("GATE_SPLIT").is_ok(), hush: false }).unwrap();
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

/// What reaches STT from the split, with and without Hush, for each
/// `*_mic.wav` (16 kHz mono) in `GATE_IN`: `<name>_sent.wav` and
/// `<name>_unhushed.wav` in `GATE_OUT` (silent where nothing was sent).
/// `cargo test -p vad-gate --features split hush_a_folder -- --ignored --nocapture`
#[cfg(all(test, feature = "split"))]
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn hush_a_folder() {
    let var = |k| std::env::var(k).unwrap();
    let cfg = GateConfig { voiceprint: var("GATE_VOICEPRINT"), model: String::new(), floor_dbfs: -45.0, threshold: 0.36, threshold_over_assistant: 0.2, num_threads: 4, split: true, hush: false };
    let mut files: Vec<_> = std::fs::read_dir(var("GATE_IN")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().ends_with("_mic.wav")).collect();
    files.sort();
    for f in files {
        let pcm = vesper::audio::i16_bytes_to_f32(&std::fs::read(&f).unwrap()[44..]);
        let name = f.file_name().unwrap().to_string_lossy().replace("_mic.wav", "");
        for tag in ["sent"] {
            let gate = VoiceGate::new(&cfg).unwrap();
            let (mut out, mut passed, t) = (vec![0.0; pcm.len()], 0, std::time::Instant::now());
            for hop in pcm.chunks_exact(HOP) {
                for (audio, speaking) in gate.filter(hop).await.unwrap() {
                    let mic = &pcm[passed..passed + audio.len()];
                    assert!(audio == mic && mic.iter().all(|s| *s == 0.0) || audio != mic, "the mic never passes on");
                    let _ = speaking;
                    out[passed..passed + audio.len()].copy_from_slice(&audio);
                    passed += audio.len();
                }
            }
            assert_eq!(passed, (pcm.len() / HOP - 1) * HOP, "every hop goes out once, one hop late");
            let mut wav = Vec::new();
            for (k, v) in [(b"RIFF", 36 + 2 * out.len() as u32), (b"WAVE", 0), (b"fmt ", 16)] {
                wav.extend_from_slice(k);
                if k != b"WAVE" { wav.extend_from_slice(&v.to_le_bytes()); }
            }
            wav.extend_from_slice(&[1, 0, 1, 0]);
            wav.extend_from_slice(&16_000u32.to_le_bytes());
            wav.extend_from_slice(&32_000u32.to_le_bytes());
            wav.extend_from_slice(&[2, 0, 16, 0]);
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&(2 * out.len() as u32).to_le_bytes());
            wav.extend(out.iter().flat_map(|s| ((s * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()));
            std::fs::write(format!("{}/{name}_{tag}.wav", var("GATE_OUT")), wav).unwrap();
            println!("{name} {tag}: {} ms a hop", t.elapsed().as_millis() as usize / pcm.len().div_ceil(HOP));
        }
    }
}
