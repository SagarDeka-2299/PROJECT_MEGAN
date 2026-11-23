//! **Hush** (weya-ai, Apache-2.0: background voices and noise) then **VoxLock**
//! (arbazsiddiqui/voxlock, Apache-2.0: only the caller's voice) in front of any
//! VAD: only that goes on, to the VAD and to STT; the mic never does. VoxLock is
//! a port of its `Stream` and `LiveStream`, on the same ONNX files (fetched at build).
//!
//! With the enrolled recording it isolates from the first sample, 24 ms behind.
//! Without one it passes the mic on until it has heard 3 s of speech, takes that
//! as the caller's voice and isolates from then on. The switch runs the call so
//! far through the model first (one started mid-speech can take the caller for
//! background), the mic passing on meanwhile.
//!
//! Hush and VoxLock each have their own thread, and the gate stays on the audio
//! path: together on one they would not keep up, though each does alone.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use async_trait::async_trait;
use ndarray::Array3;
use ort::session::Session;
use ort::value::{Tensor, Value};
use tracing::{info, warn};
use vesper::traits::VoiceActivation;

use crate::campplus::{dbfs, RATE};

const HUSH_FILE: &str = "hush-weights.bin";
const ENROLL_FILE: &str = "voxlock-enroll.onnx";
const CHUNK_FILE: &str = "voxlock-chunk-int8.onnx";
const STFT_HOP: usize = 128;
const FFT: usize = 512;
const PAD: usize = 256;
/// The network returns the caller at about -2×: this restores the input level.
const GAIN: f32 = -0.5;
/// The voice sample the network takes (3 s).
const SAMPLE: usize = 3 * RATE;
/// The most frames one model run takes.
const RUN_FRAMES: usize = 100;
const STATE: (usize, usize, usize) = (6, 32, 256);
/// Threads for one call's model: a second one does not make it faster.
const THREADS: usize = 1;
/// Mic the model runs on at a time (0.1 s): 30 ms steps cost 0.88 of real time
/// on an M-series core, 0.1 s steps 0.64.
const STEP: usize = RATE / 10;
/// How far behind real time it may fall before the mic passes on instead: late
/// speech would stall the whole call. A busy moment costs 2 s and comes back by itself.
const MAX_BEHIND: f32 = 5.0;
/// 10 ms frames of speech the sample is made of, and a frame's size.
const FRAME: usize = 160;
const SAMPLE_FRAMES: usize = SAMPLE / FRAME;
/// Speech: this much above the quietest frame of the last 2 s (below -90 dBFS is
/// a mic not open yet, not a noise floor).
const MARGIN_DB: f32 = 10.0;
const FLOOR_FRAMES: usize = 200;
/// The call so far the model runs through at the switch (10 s): it takes under
/// 7 s, the mic passing on meanwhile. What arrives in that time it does not hear:
/// it knows the caller by then, and running it too would only chase the live audio.
const WARM: usize = 10 * RATE;
/// The mic fades into the isolated voice over this (10 ms).
const FADE: usize = 160;
/// Mic this loud with the isolated voice this far under it held someone else.
const OTHER_DBFS: f32 = -35.0;
const OTHER_DROP_DB: f32 = 15.0;

/// Hush's memory starts afresh each call: this much of the mic before warms it up (50 ms).
const HUSH_WARM: usize = 800;

/// Background voices and noise out of the mic, a step at a time.
struct Hush {
    model: hush_vani::Hush,
    /// The newest [`HUSH_WARM`] of the mic.
    tail: Vec<f32>,
}

impl Hush {
    fn new() -> anyhow::Result<Self> {
        let path = vesper::resolve_model!(HUSH_FILE, None)?;
        Ok(Self { model: hush_vani::Hush::from_bytes(&std::fs::read(path)?, include_str!("../hush-weights.txt"))?, tail: Vec::new() })
    }

    /// `mic`, cleaned. It lags by the model's 10 ms, the same every step, so steps join up.
    fn clean(&mut self, mic: &[f32]) -> anyhow::Result<Vec<f32>> {
        let warm = [self.tail.as_slice(), mic].concat();
        let out = self.model.enhance(&warm)?;
        self.tail = warm[warm.len().saturating_sub(HUSH_WARM)..].to_vec();
        Ok(out[out.len().saturating_sub(mic.len())..].to_vec())
    }
}

fn session(file: &str) -> anyhow::Result<Session> {
    let path = vesper::resolve_model!(file, None)?;
    // No spinning: idle ORT threads would busy-wait between runs and starve the audio tasks.
    Ok(Session::builder()?.with_intra_threads(THREADS)?.with_intra_op_spinning(false)?.commit_from_file(path)?)
}

/// The caller's loudest 3 s in `pcm`'s first 30 s (what VoxLock is benchmarked with).
fn loud_sample(pcm: &[f32]) -> &[f32] {
    let seg = &pcm[..pcm.len().min(30 * RATE)];
    let energy: Vec<f32> = seg.chunks_exact(FRAME).map(|f| f.iter().map(|x| x * x).sum::<f32>()).collect();
    if energy.len() <= SAMPLE_FRAMES {
        return seg;
    }
    let (mut sum, mut best, mut at) = (energy[..SAMPLE_FRAMES].iter().sum::<f32>(), 0.0, 0);
    best += sum;
    for i in SAMPLE_FRAMES..energy.len() {
        sum += energy[i] - energy[i - SAMPLE_FRAMES];
        if sum > best {
            (best, at) = (sum, i + 1 - SAMPLE_FRAMES);
        }
    }
    &seg[at * FRAME..at * FRAME + SAMPLE]
}

/// The model locked to one voice (`Stream`): samples in, the voice out, position
/// for position, the last 24 ms held back.
struct Stream {
    chunk: Session,
    voice: [Value; 3],
    h: Vec<f32>,
    c: Vec<f32>,
    /// The first samples, until the start padding can be made.
    head: Vec<f32>,
    /// Padded input no frame has used up yet.
    buf: Option<Vec<f32>>,
    ola: Vec<f32>,
    env: Vec<f32>,
    window: Vec<f32>,
    /// Leading padded samples still to drop from the output.
    dropped: usize,
    fed: usize,
    given: usize,
}

impl Stream {
    fn new(mut enroll: Session, chunk: Session, sample: &[f32]) -> anyhow::Result<Self> {
        anyhow::ensure!(sample.len() >= SAMPLE, "the voice sample must be at least 3 s long");
        let sample = if sample.len() == SAMPLE { sample } else { loud_sample(sample) };
        let outputs = enroll.run(ort::inputs!["enroll" => Tensor::from_array(([1, SAMPLE], sample[..SAMPLE].to_vec()))?])?;
        let voice = ["enroll_n", "k", "v"].map(|name| -> anyhow::Result<Value> {
            let (shape, data) = outputs[name].try_extract_tensor::<f32>()?;
            let shape: Vec<usize> = shape.iter().map(|d| *d as usize).collect();
            Ok(Tensor::from_array((shape, data.to_vec()))?.into_dyn())
        });
        let [a, b, c] = voice;
        let n = STATE.0 * STATE.1 * STATE.2;
        let window = (0..FFT).map(|i| (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FFT as f32).cos()).powi(2)).collect();
        Ok(Self { chunk, voice: [a?, b?, c?], h: vec![0.0; n], c: vec![0.0; n], head: Vec::new(), buf: None, ola: vec![0.0; FFT], env: vec![0.0; FFT], window, dropped: 0, fed: 0, given: 0 })
    }

    fn push(&mut self, x: &[f32]) -> anyhow::Result<Vec<f32>> {
        self.fed += x.len();
        let mut buf = match self.buf.take() {
            Some(mut buf) => {
                buf.extend_from_slice(x);
                buf
            }
            None => {
                self.head.extend_from_slice(x);
                if self.head.len() <= PAD {
                    return Ok(Vec::new());
                }
                self.dropped = PAD;
                self.head[1..=PAD].iter().rev().chain(&self.head).copied().collect() // the STFT's reflected start
            }
        };
        let mut out = Vec::with_capacity(buf.len());
        while buf.len() >= FFT {
            let k = RUN_FRAMES.min(1 + (buf.len() - FFT) / STFT_HOP);
            let seg = buf[..(k - 1) * STFT_HOP + FFT].to_vec();
            self.frames(seg, k)?;
            let done = k * STFT_HOP; // no later frame touches these
            let y = self.ola.iter().zip(&self.env).take(done).map(|(o, e)| o / if *e > 1e-11 { *e } else { 1.0 } * GAIN);
            out.extend(y.skip(self.dropped));
            self.dropped = self.dropped.saturating_sub(done);
            self.ola.drain(..done);
            self.env.drain(..done);
            buf.drain(..done);
        }
        self.buf = Some(buf);
        self.given += out.len();
        Ok(out)
    }

    /// One model run: `k` frames of `seg` overlap-added onto what is pending.
    fn frames(&mut self, seg: Vec<f32>, k: usize) -> anyhow::Result<()> {
        let state = |s: &[f32]| -> anyhow::Result<Value> { Ok(Value::from_array(Array3::from_shape_vec(STATE, s.to_vec())?)?.into_dyn()) };
        let (h, c) = (state(&self.h)?, state(&self.c)?);
        let wav = Tensor::from_array(([1, seg.len()], seg))?;
        let outputs = self.chunk.run(ort::inputs!["wav" => wav, "enroll_n" => &self.voice[0], "k" => &self.voice[1], "v" => &self.voice[2], "h" => h, "c" => c])?;
        let (_, frames) = outputs["frames"].try_extract_tensor::<f32>()?;
        self.ola.resize(FFT + k * STFT_HOP, 0.0);
        self.env.resize(FFT + k * STFT_HOP, 0.0);
        for (j, frame) in frames.chunks_exact(FFT).enumerate() {
            for (i, v) in frame.iter().enumerate() {
                self.ola[j * STFT_HOP + i] += v;
                self.env[j * STFT_HOP + i] += self.window[i];
            }
        }
        self.h.copy_from_slice(outputs["h_out"].try_extract_tensor::<f32>()?.1);
        self.c.copy_from_slice(outputs["c_out"].try_extract_tensor::<f32>()?.1);
        Ok(())
    }
}

/// Picks out 3 s of speech: frames where the mic is well above its noise floor
/// (a window minimum, so someone who talks without pausing still fills the
/// sample), taken from the audio the model will hear. The level is the mic's:
/// Hush leaves near-digital silence between words, which has no floor to judge by.
#[derive(Default)]
struct Finder {
    voiced: Vec<f32>,
    energy: VecDeque<f32>,
    rest: Vec<f32>,
    rest_mic: Vec<f32>,
}

impl Finder {
    /// The sample, once there is one. `chunk`: what the model hears, `mic` the same
    /// audio as it came. `skip`: the assistant is speaking: its echo must not become the voice.
    fn hear(&mut self, chunk: &[f32], mic: &[f32], skip: bool) -> Option<Vec<f32>> {
        self.rest.extend_from_slice(chunk);
        self.rest_mic.extend_from_slice(mic);
        let whole = self.rest.len().min(self.rest_mic.len()) / FRAME * FRAME;
        for (f, take) in self.rest_mic[..whole].chunks_exact(FRAME).zip(self.rest[..whole].chunks_exact(FRAME)) {
            let e = 10.0 * (f.iter().map(|x| x * x).sum::<f32>() / FRAME as f32 + 1e-10).log10();
            if e > -90.0 {
                self.energy.push_back(e);
                if self.energy.len() > FLOOR_FRAMES {
                    self.energy.pop_front();
                }
            }
            let floor = self.energy.iter().copied().fold(f32::MAX, f32::min);
            if !skip && self.energy.len() >= 20 && e >= floor + MARGIN_DB {
                self.voiced.extend_from_slice(take);
            }
        }
        self.rest.drain(..whole);
        self.rest_mic.drain(..whole);
        (self.voiced.len() >= SAMPLE).then(|| self.voiced[..SAMPLE].to_vec())
    }
}

enum Mode {
    /// Passing the mic on: VoxLock broke or could not load.
    Off,
    Finding { enroll: Session, chunk: Session, finder: Finder, call: Vec<f32> },
    CatchingUp(JoinHandle<anyhow::Result<Stream>>),
    /// `skip`: output still to drop; `mic`: input for the fade-in.
    Locked { stream: Box<Stream>, skip: usize, mic: Vec<f32>, faded: usize },
}

struct Isolator {
    mode: Mode,
    /// Seconds behind real time.
    behind: f32,
}

impl Isolator {
    fn new(voice: Option<&[f32]>) -> anyhow::Result<Self> {
        let (enroll, chunk) = (session(ENROLL_FILE)?, session(CHUNK_FILE)?);
        Ok(Self::with(match voice {
            Some(sample) => Mode::Locked { stream: Box::new(Stream::new(enroll, chunk, sample)?), skip: 0, mic: Vec::new(), faded: FADE },
            None => Mode::Finding { enroll, chunk, finder: Finder::default(), call: Vec::new() },
        }))
    }

    fn with(mode: Mode) -> Self {
        Self { mode, behind: 0.0 }
    }

    /// `chunk` (the mic, cleaned by Hush or not) in, what is ready of the voice out.
    /// `mic`: the same audio as it came.
    fn push(&mut self, chunk: &[f32], mic: &[f32], assistant: bool) -> Vec<f32> {
        let t = std::time::Instant::now();
        let out = self.step(chunk, mic, assistant);
        self.behind = (self.behind + t.elapsed().as_secs_f32() - chunk.len() as f32 / RATE as f32).max(0.0);
        let out = out.and_then(|out| if self.behind > MAX_BEHIND { anyhow::bail!("{:.1} s behind real time", self.behind) } else { Ok(out) });
        out.unwrap_or_else(|e| {
            warn!(target: "vad_gate", "voice isolation stopped — the mic passes on: {e:#}");
            self.mode = Mode::Off;
            chunk.to_vec()
        })
    }

    fn step(&mut self, chunk: &[f32], mic: &[f32], assistant: bool) -> anyhow::Result<Vec<f32>> {
        match &mut self.mode {
            Mode::Off => {}
            Mode::Finding { finder, call, .. } => {
                call.extend_from_slice(chunk);
                call.drain(..call.len().saturating_sub(WARM));
                if let Some(sample) = finder.hear(chunk, mic, assistant) {
                    let Mode::Finding { enroll, chunk: model, call, .. } = std::mem::replace(&mut self.mode, Mode::Off) else { unreachable!() };
                    info!(target: "vad_gate", "🔒 heard 3 s of the caller — locking onto their voice");
                    let job = std::thread::spawn(move || {
                        let mut stream = Stream::new(enroll, model, &sample)?;
                        stream.push(&call)?;
                        Ok(stream)
                    });
                    self.mode = Mode::CatchingUp(job);
                }
            }
            Mode::CatchingUp(job) => {
                if job.is_finished() {
                    let Mode::CatchingUp(job) = std::mem::replace(&mut self.mode, Mode::Off) else { unreachable!() };
                    let stream = job.join().map_err(|_| anyhow::anyhow!("the warm-up panicked"))??;
                    let skip = stream.fed - stream.given; // the mic already went out for these
                    info!(target: "vad_gate", "🔒 isolating from here on");
                    self.mode = Mode::Locked { stream: Box::new(stream), skip, mic: Vec::new(), faded: 0 };
                }
            }
            Mode::Locked { stream, skip, mic, faded } => {
                if *faded < FADE {
                    mic.extend_from_slice(chunk);
                }
                let mut y = stream.push(chunk)?;
                let cut = (*skip).min(y.len());
                *skip -= cut;
                y.drain(..cut);
                let n = y.len().min(FADE - *faded);
                for (i, s) in y[..n].iter_mut().enumerate() {
                    let r = (*faded + i + 1) as f32 / FADE as f32;
                    *s = r * *s + (1.0 - r) * mic[*faded + i];
                }
                *faded += n;
                return Ok(y);
            }
        }
        Ok(chunk.to_vec())
    }
}

/// A VAD that hears only the isolated voice.
pub struct Isolated {
    vad: Arc<dyn VoiceActivation>,
    /// To the model's thread (it ends with this), and what it has made of it.
    mic: Sender<Vec<f32>>,
    clean: Mutex<Receiver<Vec<f32>>>,
    /// The voice not yet in a whole chunk (the VAD takes chunks of one size).
    voice: Mutex<Vec<f32>>,
    assistant: Arc<AtomicBool>,
    other: Arc<AtomicBool>,
}

impl Isolated {
    /// `voice`: the enrolled recording (16 kHz mono); without one it finds the caller by itself.
    /// `isolate`: keep only the caller's voice (off: the mic, cleaned or not, passes on).
    /// `hush`: clean the mic with Hush first.
    pub fn new(vad: Arc<dyn VoiceActivation>, voice: Option<&[f32]>, isolate: bool, hush: bool) -> anyhow::Result<Self> {
        let isolator = if isolate { Isolator::new(voice)? } else { Isolator::with(Mode::Off) };
        let hush = hush.then(Hush::new).transpose().map_err(|e| warn!(target: "vad_gate", "no Hush this call: {e:#}")).ok().flatten();
        info!(target: "vad_gate", enrolled = voice.is_some(), isolate, hush = hush.is_some(), "✅ voice clean-up ready");
        Ok(Self::around(vad, hush, isolator))
    }

    fn around(vad: Arc<dyn VoiceActivation>, mut hush: Option<Hush>, mut isolator: Isolator) -> Self {
        let (mic, inbox) = channel::<Vec<f32>>();
        let (hushed, steps) = channel::<(Option<Vec<f32>>, Vec<f32>)>();
        let (outbox, clean) = channel();
        let (assistant, other) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (speaking, heard_other) = (assistant.clone(), other.clone());
        std::thread::spawn(move || {
            let mut waiting = Vec::new();
            while let Ok(chunk) = inbox.recv() {
                waiting.extend(chunk);
                waiting.extend(inbox.try_iter().flatten()); // behind: one bigger run costs less
                if waiting.len() < STEP {
                    continue;
                }
                let cleaned = hush.as_mut().and_then(|h| h.clean(&waiting).map_err(|e| warn!(target: "vad_gate", "Hush: {e:#}")).ok());
                if hushed.send((cleaned, std::mem::take(&mut waiting))).is_err() {
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            while let Ok((cleaned, waiting)) = steps.recv() {
                let voice = isolator.push(cleaned.as_ref().unwrap_or(&waiting), &waiting, speaking.load(Ordering::Relaxed));
                // ponytail: by level, so loud noise counts as someone too; a speaker check on the mic if that shows.
                if dbfs(&waiting) >= OTHER_DBFS && dbfs(&voice) < dbfs(&waiting) - OTHER_DROP_DB {
                    heard_other.store(true, Ordering::Relaxed);
                }
                if outbox.send(voice).is_err() {
                    return;
                }
            }
        });
        Self { vad, mic, clean: Mutex::new(clean), voice: Mutex::default(), assistant, other }
    }
}

#[async_trait]
impl VoiceActivation for Isolated {
    async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool> {
        Ok(self.filter(chunk).await?.iter().any(|(_, speaking)| *speaking))
    }

    fn report_ms(&self) -> u32 {
        self.vad.report_ms() + (STEP * 1000 / RATE) as u32
    }

    fn assistant_speaking(&self, on: bool) {
        self.assistant.store(on, Ordering::Relaxed);
        self.vad.assistant_speaking(on);
    }

    fn heard_other(&self) -> bool {
        self.vad.heard_other() | self.other.swap(false, Ordering::Relaxed)
    }

    async fn filter(&self, chunk: &[f32]) -> anyhow::Result<Vec<(Vec<f32>, bool)>> {
        self.mic.send(chunk.to_vec())?;
        let pieces: Vec<Vec<f32>> = {
            let mut voice = self.voice.lock().unwrap_or_else(|p| p.into_inner());
            voice.extend(self.clean.lock().unwrap_or_else(|p| p.into_inner()).try_iter().flatten());
            let n = chunk.len().max(1);
            let whole = voice.len() / n * n;
            let pieces = voice[..whole].chunks(n).map(<[f32]>::to_vec).collect();
            voice.drain(..whole);
            pieces
        };
        let mut out = Vec::new();
        for piece in pieces {
            out.extend(self.vad.filter(&piece).await?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper::traits::EnergyVad;

    fn tone(n: usize, level: f32) -> Vec<f32> {
        (0..n).map(|i| (i as f32 * 0.1).sin() * level).collect()
    }

    /// Speech with its gaps: 0.3 s on, 0.1 s off, for `secs`.
    fn talk(secs: usize) -> Vec<f32> {
        (0..secs * 5 / 2).flat_map(|_| [tone(4_800, 0.3), tone(1_600, 0.001)].concat()).collect()
    }

    #[test]
    fn the_sample_is_the_speech_not_the_silence_or_the_assistant() {
        let mut finder = Finder::default();
        assert!(finder.hear(&tone(RATE, 0.001), &tone(RATE, 0.001), false).is_none(), "the noise floor");
        assert!(finder.hear(&talk(8), &talk(8), true).is_none(), "the assistant's echo");
        assert!(finder.hear(&talk(2), &talk(2), false).is_none(), "1.5 s of speech is not enough");
        assert_eq!(finder.hear(&talk(3), &talk(3), false).map(|s| s.len()), Some(SAMPLE));
    }

    #[test]
    fn the_loudest_three_seconds() {
        let pcm = [tone(5 * RATE, 0.01), tone(3 * RATE, 0.5), tone(5 * RATE, 0.01)].concat();
        let sample = loud_sample(&pcm);
        assert_eq!(sample.len(), SAMPLE);
        assert!(dbfs(sample) > dbfs(&tone(RATE, 0.4)), "{}", dbfs(sample));
    }

    #[tokio::test]
    async fn the_vad_gets_chunks_of_one_size_and_every_sample_once() {
        let vad = Isolated::around(Arc::new(EnergyVad::default()), None, Isolator::with(Mode::Off));
        let pcm = tone(16_000, 0.3);
        let mut out = Vec::new();
        for c in pcm.chunks_exact(512).chain(std::iter::repeat_n(&pcm[..512], 20)) {
            for (piece, speaking) in vad.filter(c).await.unwrap() {
                assert!(speaking);
                assert_eq!(piece.len(), 512);
                out.extend(piece);
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await; // the model's thread
        }
        assert!(out.len() >= 15_360, "{}", out.len());
        assert_eq!(out[..15_360], pcm[..15_360]);
    }
}

/// Against VoxLock's Python on the same audio (`ISO_MIC`, `ISO_SAMPLE`: 16 kHz
/// WAVs; `ISO_PYTHON`: raw f32 it returned): `cargo test -p vad-gate matches_the_python_voxlock -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore]
fn matches_the_python_voxlock() {
    let wav = |k| vesper::audio::i16_bytes_to_f32(&std::fs::read(std::env::var(k).unwrap()).unwrap()[44..]);
    let (mic, sample) = (wav("ISO_MIC"), wav("ISO_SAMPLE"));
    let python: Vec<f32> = std::fs::read(std::env::var("ISO_PYTHON").unwrap()).unwrap().chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let t = std::time::Instant::now();
    let mut stream = Stream::new(session(ENROLL_FILE).unwrap(), session(CHUNK_FILE).unwrap(), &sample).unwrap();
    println!("locked in {:?}", t.elapsed());
    let t = std::time::Instant::now();
    let ours: Vec<f32> = mic.chunks(1600).flat_map(|c| stream.push(c).unwrap()).collect();
    println!("{:.2} of real time, 100 ms steps", t.elapsed().as_secs_f32() / (mic.len() as f32 / RATE as f32));
    let n = ours.len().min(python.len());
    let worst = ours[..n].iter().zip(&python[..n]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    println!("{n} samples, worst difference {worst}");
    assert!(worst < 0.01);
}

#[cfg(test)]
#[test]
fn the_level_is_the_mics_the_sample_what_the_model_hears() {
    let tone = |n: usize, level: f32| (0..n).map(|i| (i as f32 * 0.1).sin() * level).collect::<Vec<f32>>();
    let mut finder = Finder::default();
    // Speech with its gaps, as the mic has it and as Hush leaves it (gaps without a floor).
    let mic: Vec<f32> = (0..12).flat_map(|_| [tone(4_800, 0.3), tone(1_600, 0.001)].concat()).collect();
    let hushed: Vec<f32> = (0..12).flat_map(|_| [vec![0.5; 4_800], vec![0.0; 1_600]].concat()).collect();
    assert_eq!(finder.hear(&hushed, &mic, false).map(|s| s.iter().all(|v| *v == 0.5)), Some(true));
}
