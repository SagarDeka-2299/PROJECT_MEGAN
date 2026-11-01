//! The whole call as one WAV, written as it happens: channel 1 the user's
//! mic, 2 VESPER as heard and — with the voice splitter on — 3 to 5 the
//! voices it split the mic into, 6 what went to STT; 16-bit at the input rate, on one timeline
//! from the start of the call (`trace-audio/<call>/call.wav`, so the remote
//! door serves it at `/audio/<call>/call.wav`).
//!
//! The timeline starts at the call's start (the instant the call's events
//! are timed from), so the recording and the event timeline line up. The mic
//! is placed from when its first audio arrives, then continuously. VESPER's audio leaves the
//! session `lead + latency` before it is heard, so it is placed by wall clock
//! that much later; a barge-in or a hold cuts what was sent but never heard.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use vesper::audio::{i16_bytes_to_f32, Resampler};

/// Frames kept in memory before they are written: later than this, VESPER's
/// audio can no longer land (it is placed at most `lead + latency` ahead).
const KEEP: Duration = Duration::from_secs(3);

/// Channels at most: the mic, VESPER, the splitter's three voices and what went to STT.
const MAX_CHANNELS: usize = 6;
type Frame = [i16; MAX_CHANNELS];

pub struct Recorder(Mutex<Rec>);

struct Rec {
    out: BufWriter<File>,
    rate: u32,
    t0: Instant,
    /// How long after leaving the session VESPER's audio is heard.
    heard_after: Duration,
    /// Channels in the file (2, or 6 with the voices).
    channels: usize,
    /// Frames from `written` on.
    pending: VecDeque<Frame>,
    written: u64,
    /// The next mic frame, and the frame after VESPER's last.
    left: u64,
    right: u64,
    /// VESPER's rate to the file's.
    resampler: Option<Resampler>,
    /// The mic's first audio arrived (it is placed from then on, from frame `mic_at`).
    mic_started: bool,
    mic_at: u64,
    done: bool,
}

impl Recorder {
    /// A new recording at `path` whose time 0 is `t0`: the mic at `rate`,
    /// VESPER at `reply_rate`, heard `heard_after` after it leaves the session;
    /// `voices`: room for the splitter's voices and what went to STT too.
    pub fn create(path: &Path, rate: u32, reply_rate: u32, heard_after: Duration, t0: Instant, voices: bool) -> anyhow::Result<Arc<Self>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut out = BufWriter::new(File::create(path)?);
        let channels = if voices { MAX_CHANNELS } else { 2 };
        out.write_all(&header(rate, channels, 0))?;
        let resampler = (reply_rate != rate).then(|| Resampler::new(reply_rate, rate)).transpose()?;
        let rec = Rec { out, rate, t0, heard_after, channels, pending: VecDeque::new(), written: 0, left: 0, right: 0, resampler, mic_started: false, mic_at: 0, done: false };
        Ok(Arc::new(Self(Mutex::new(rec))))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Rec> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Mic audio (i16 LE mono at the input rate), as it arrives.
    pub fn mic(&self, bytes: &[u8]) {
        let mut r = self.lock();
        let samples: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        // The first audio ends now: the mic started that long before (a mic that
        // starts late leaves silence before it, not a shift of the whole call).
        if !std::mem::replace(&mut r.mic_started, true) {
            r.left = r.now().saturating_sub(samples.len() as u64);
            r.mic_at = r.left;
        }
        let at = r.left;
        r.left += samples.len() as u64;
        r.place(at, &samples, 0);
        let keep = r.frames(KEEP);
        let upto = r.left.saturating_sub(keep);
        r.flush(upto);
    }

    /// VESPER's audio (i16 LE mono at the output rate), as it leaves the session.
    pub fn reply(&self, bytes: &[u8]) {
        let mut r = self.lock();
        let pcm = i16_bytes_to_f32(bytes);
        let pcm = match r.resampler.as_mut() {
            Some(rs) => {
                let mut out = Vec::new();
                let _ = rs.process_chunk(&pcm, &mut out);
                out
            }
            None => pcm,
        };
        let heard = r.now() + r.frames(r.heard_after);
        let at = r.right.max(heard);
        let samples: Vec<i16> = pcm.iter().map(|s| (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16).collect();
        r.right = at + samples.len() as u64;
        r.place(at, &samples, 1);
    }

    /// Part of the mic split into voices, from mic sample `at` (the voices
    /// line up with the mic they came from). Without room for voices: ignored.
    pub fn voices(&self, at: u64, voices: &[Vec<f32>]) {
        for (k, v) in voices.iter().take(MAX_CHANNELS - 3).enumerate() {
            self.track(at, v, 2 + k);
        }
    }

    /// What went to STT, from mic sample `at`.
    pub fn sent(&self, at: u64, voice: &[f32]) {
        self.track(at, voice, MAX_CHANNELS - 1);
    }

    fn track(&self, at: u64, pcm: &[f32], ch: usize) {
        let mut r = self.lock();
        if r.channels < MAX_CHANNELS || !r.mic_started {
            return;
        }
        let at = r.mic_at + at;
        let samples: Vec<i16> = pcm.iter().map(|s| (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16).collect();
        r.place(at, &samples, ch);
    }

    /// A barge-in or a hold: what was sent but not heard yet never will be.
    pub fn cut(&self) {
        let mut r = self.lock();
        let now = r.now();
        if r.right > now {
            let from = now.saturating_sub(r.written) as usize;
            for f in r.pending.iter_mut().skip(from) {
                f[1] = 0;
            }
            r.right = now;
        }
    }

    /// Write everything and fix the header (also on drop).
    pub fn finish(&self) {
        let mut r = self.lock();
        if std::mem::replace(&mut r.done, true) {
            return;
        }
        let end = r.written + r.pending.len() as u64;
        r.flush(end);
        let (rate, channels, frames) = (r.rate, r.channels, r.written);
        let fixed = r.out.flush().and_then(|()| r.out.seek(SeekFrom::Start(0))).and_then(|_| r.out.write_all(&header(rate, channels, frames))).and_then(|()| r.out.flush());
        if let Err(e) = fixed {
            tracing::warn!(target: "vesperd", "call recording not finished: {e}");
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Rec {
    fn frames(&self, d: Duration) -> u64 {
        (d.as_secs_f64() * self.rate as f64) as u64
    }

    /// The frame being heard now (wall clock).
    fn now(&self) -> u64 {
        self.frames(self.t0.elapsed())
    }

    /// `samples` into channel `ch` from frame `at` (what falls before the
    /// written part is too late to keep).
    fn place(&mut self, at: u64, samples: &[i16], ch: usize) {
        let end = at + samples.len() as u64;
        while self.written + (self.pending.len() as u64) < end {
            self.pending.push_back([0; MAX_CHANNELS]);
        }
        for (i, s) in samples.iter().enumerate() {
            let Some(k) = (at + i as u64).checked_sub(self.written) else { continue };
            self.pending[k as usize][ch] = *s;
        }
    }

    fn flush(&mut self, upto: u64) {
        let mut buf = Vec::new();
        while self.written < upto {
            let Some(f) = self.pending.pop_front() else { break };
            for s in &f[..self.channels] {
                buf.extend_from_slice(&s.to_le_bytes());
            }
            self.written += 1;
        }
        if let Err(e) = self.out.write_all(&buf) {
            tracing::warn!(target: "vesperd", "call recording: {e}");
        }
    }
}

/// A 16-bit PCM WAV header for `frames` frames of `channels` channels.
fn header(rate: u32, channels: usize, frames: u64) -> Vec<u8> {
    let block = 2 * channels as u32;
    let data = (frames * block as u64).min(u32::MAX as u64 - 36) as u32;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&(channels as u16).to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * block).to_le_bytes());
    h.extend_from_slice(&(block as u16).to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data.to_le_bytes());
    h
}

/// Put `rec` between the session and its audio: every mic chunk and every
/// reply chunk passes through it on its way. Returns the ends the audio uses.
pub fn tap(rec: Arc<Recorder>, session_in: mpsc::UnboundedSender<Vec<u8>>, mut session_out: mpsc::Receiver<Vec<u8>>, capacity: usize) -> (mpsc::UnboundedSender<Vec<u8>>, mpsc::Receiver<Vec<u8>>) {
    let (mic_tx, mut mic_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (spk_tx, spk_rx) = mpsc::channel(capacity.max(1));
    let r = rec.clone();
    tokio::spawn(async move {
        while let Some(pcm) = mic_rx.recv().await {
            r.mic(&pcm);
            if session_in.send(pcm).is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(pcm) = session_out.recv().await {
            rec.reply(&pcm);
            if spk_tx.send(pcm).await.is_err() {
                break;
            }
        }
        rec.finish(); // the session ended
    });
    (mic_tx, spk_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> (u32, Vec<(i16, i16)>) {
        let b = std::fs::read(path).unwrap();
        let rate = u32::from_le_bytes(b[24..28].try_into().unwrap());
        let n = u32::from_le_bytes(b[40..44].try_into().unwrap()) as usize;
        let frames = b[44..44 + n].chunks_exact(4).map(|f| (i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]]))).collect();
        (rate, frames)
    }

    #[test]
    fn mic_left_reply_right_on_one_timeline() {
        let path = std::env::temp_dir().join(format!("vesper-rec-{}.wav", std::process::id()));
        let rec = Recorder::create(&path, 1_000, 1_000, Duration::ZERO, Instant::now(), false).unwrap();
        rec.mic(&[100i16; 500].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.reply(&[200i16; 100].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.mic(&[100i16; 500].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.finish();
        let (rate, frames) = read(&path);
        assert_eq!((rate, frames.len()), (1_000, 1_000), "the mic sets the length");
        assert!(frames.iter().all(|f| f.0 == 100), "the mic is all on the left");
        let reply: Vec<usize> = frames.iter().enumerate().filter(|(_, f)| f.1 == 200).map(|(i, _)| i).collect();
        assert_eq!(reply.len(), 100, "the reply is on the right, once");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_split_voices_line_up_with_the_mic_they_came_from() {
        let path = std::env::temp_dir().join(format!("vesper-voices-{}.wav", std::process::id()));
        let rec = Recorder::create(&path, 1_000, 1_000, Duration::ZERO, Instant::now(), true).unwrap();
        rec.mic(&[100i16; 500].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.voices(200, &[vec![0.25; 100], vec![0.5; 100], vec![-0.25; 100]]); // mic samples 200..300
        rec.sent(250, &[0.125; 50]);
        rec.finish();
        let b = std::fs::read(&path).unwrap();
        assert_eq!(u16::from_le_bytes([b[22], b[23]]), 6, "six channels");
        let frames: Vec<Vec<i16>> = b[44..].chunks_exact(12).map(|f| f.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect()).collect();
        assert_eq!(frames.len(), 500);
        let start = frames.iter().position(|f| f[0] == 100).unwrap();
        assert!(frames[start + 200..start + 300].iter().all(|f| f[2] == 8192 && f[3] == 16384 && f[4] == -8192), "each voice in its channel, where its mic audio is");
        assert!(frames[start + 250..start + 300].iter().all(|f| f[5] == 4096), "what went to STT, in its own channel");
        assert!(frames[start..start + 200].iter().all(|f| f[2..] == [0, 0, 0, 0]), "nothing before");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_late_mic_starts_where_it_was_heard() {
        let path = std::env::temp_dir().join(format!("vesper-late-{}.wav", std::process::id()));
        let t0 = Instant::now() - Duration::from_millis(300); // the call started 300 ms ago
        let rec = Recorder::create(&path, 1_000, 1_000, Duration::ZERO, t0, false).unwrap();
        rec.mic(&[100i16; 100].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.finish();
        let (_, frames) = read(&path);
        let first = frames.iter().position(|f| f.0 == 100).unwrap();
        assert!((195..=215).contains(&first), "its first sample at ~200 ms (300 ms now − 100 ms of audio), not 0: {first}");
        assert!(frames[..first].iter().all(|f| f.0 == 0), "silence before it");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_cut_drops_what_was_never_heard() {
        let path = std::env::temp_dir().join(format!("vesper-cut-{}.wav", std::process::id()));
        let rec = Recorder::create(&path, 1_000, 1_000, Duration::from_millis(400), Instant::now(), false).unwrap();
        rec.reply(&[200i16; 300].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.cut(); // heard only from 400 ms on, which has not come yet
        rec.mic(&[1i16; 800].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>());
        rec.finish();
        let (_, frames) = read(&path);
        assert!(frames.iter().all(|f| f.1 == 0), "nothing of the cut reply remains");
        let _ = std::fs::remove_file(path);
    }
}
