//! # `media` — what the call's streams hold, for prompts to take
//!
//! The mic and the camera keep their recent past here, and a prompt names a
//! piece of it with one of [`NAMES`] (`@mic_10s`, `@camera_now`, …). Before a
//! prompt is sent, [`Media::parts`] cuts it at those names into text, audio
//! and pictures.
//!
//! The mic's audio is what the VAD handed on (the user's voice, isolated when
//! isolation is on); the camera's pictures are JPEGs the browser sends, about
//! one a second.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What a prompt can name, what it holds, and the input it needs of a model
/// (OpenRouter's `input_modalities`: `audio`, `image`, `video`).
pub const NAMES: &[(&str, &str, &str)] = &[
    ("mic_turn", "Your voice in your latest turn", "audio"),
    ("mic_10s", "The last 10 seconds of your voice", "audio"),
    ("camera_now", "The camera's latest picture", "image"),
    ("camera_5s", "One camera picture a second, from the last 5 seconds", "image"),
];

const MIC_KEEP: Duration = Duration::from_secs(10);
const CAMERA_KEEP: Duration = Duration::from_secs(5);
/// A picture older than this is not "now": the camera stopped.
const CAMERA_STALE: Duration = Duration::from_secs(3);
/// A turn longer than this keeps only its end.
const TURN_KEEP: Duration = Duration::from_secs(60);

/// A piece of a prompt.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    /// A WAV file.
    Audio(Vec<u8>),
    /// A JPEG file.
    Image(Vec<u8>),
}

impl Part {
    pub fn is_text(&self) -> bool {
        matches!(self, Part::Text(_))
    }
}

/// The text of `parts`, with each picture or clip named.
pub fn text_of(parts: &[Part]) -> String {
    parts.iter().map(|p| match p {
        Part::Text(t) => t.as_str(),
        Part::Audio(_) => "[audio]",
        Part::Image(_) => "[picture]",
    }).collect()
}

pub fn is_media(name: &str) -> bool {
    NAMES.iter().any(|(n, ..)| *n == name)
}

/// The recent past of the call's streams.
pub struct Media {
    rate: u32,
    mic: Mutex<VecDeque<f32>>,
    turn: Mutex<Vec<f32>>,
    camera: Mutex<VecDeque<(Instant, Vec<u8>)>>,
}

impl Media {
    /// `rate`: the mic's sample rate.
    pub fn new(rate: u32) -> Self {
        Self { rate, mic: Mutex::default(), turn: Mutex::default(), camera: Mutex::default() }
    }

    fn keep(&self, d: Duration) -> usize {
        (d.as_secs_f32() * self.rate as f32) as usize
    }

    /// The mic, as it is heard.
    pub fn mic(&self, pcm: &[f32]) {
        let mut mic = lock(&self.mic);
        mic.extend(pcm);
        let extra = mic.len().saturating_sub(self.keep(MIC_KEEP));
        mic.drain(..extra);
    }

    /// A new turn of the user's: what it says replaces the last one.
    pub fn turn_started(&self) {
        lock(&self.turn).clear();
    }

    /// The user's turn, as it goes to STT.
    pub fn turn(&self, pcm: &[f32]) {
        let mut turn = lock(&self.turn);
        turn.extend_from_slice(pcm);
        let extra = turn.len().saturating_sub(self.keep(TURN_KEEP));
        turn.drain(..extra);
    }

    /// A camera picture (JPEG).
    pub fn camera(&self, jpeg: Vec<u8>) {
        self.camera_at(Instant::now(), jpeg);
    }

    fn camera_at(&self, at: Instant, jpeg: Vec<u8>) {
        let mut cam = lock(&self.camera);
        cam.push_back((at, jpeg));
        while cam.front().is_some_and(|(t, _)| at.duration_since(*t) > CAMERA_KEEP) {
            cam.pop_front();
        }
    }

    /// What `name` holds now (empty: nothing yet).
    fn take(&self, name: &str, now: Instant) -> Vec<Part> {
        let audio = |pcm: Vec<f32>| if pcm.is_empty() { Vec::new() } else { vec![Part::Audio(crate::audio::wav(&pcm, self.rate))] };
        match name {
            "mic_turn" => audio(lock(&self.turn).clone()),
            "mic_10s" => audio(lock(&self.mic).iter().copied().collect()),
            "camera_now" => lock(&self.camera).back().filter(|(t, _)| now.duration_since(*t) <= CAMERA_STALE).map(|(_, j)| Part::Image(j.clone())).into_iter().collect(),
            "camera_5s" => {
                // One a second, oldest first: the latest of each second.
                let cam = lock(&self.camera);
                let mut out: Vec<(u64, &Vec<u8>)> = Vec::new();
                for (t, j) in cam.iter().filter(|(t, _)| now.duration_since(*t) <= CAMERA_KEEP) {
                    let second = now.duration_since(*t).as_secs();
                    match out.last_mut() {
                        Some(last) if last.0 == second => last.1 = j,
                        _ => out.push((second, j)),
                    }
                }
                out.into_iter().map(|(_, j)| Part::Image(j.clone())).collect()
            }
            _ => Vec::new(),
        }
    }

    /// `prompt` cut at each media name into its text and the media it names.
    /// A name with nothing behind it yet says so in words.
    pub fn parts(&self, prompt: &str) -> Vec<Part> {
        self.parts_at(prompt, Instant::now())
    }

    fn parts_at(&self, prompt: &str, now: Instant) -> Vec<Part> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut rest = prompt;
        while let Some(at) = rest.find('@') {
            let after = &rest[at + 1..];
            let len = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
            let name = &after[..len];
            let word_before = rest[..at].chars().next_back().or(text.chars().next_back()).is_some_and(|c| c.is_alphanumeric());
            if word_before || !is_media(name) {
                text.push_str(&rest[..at + 1]);
                rest = after;
                continue;
            }
            text.push_str(&rest[..at]);
            let media = self.take(name, now);
            if media.is_empty() {
                text.push_str(&format!("(no {} yet)", NAMES.iter().find(|(n, ..)| *n == name).map_or(name, |(_, about, _)| about).to_lowercase()));
            } else {
                if !text.is_empty() {
                    out.push(Part::Text(std::mem::take(&mut text)));
                }
                out.extend(media);
            }
            rest = &after[len..];
        }
        text.push_str(rest);
        if !text.is_empty() {
            out.push(Part::Text(text));
        }
        out
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_is_cut_at_its_media() {
        let m = Media::new(1_000);
        m.mic(&[0.5; 400]);
        let parts = m.parts("Hear @mic_10s and see @camera_now. Mail me@mic_10s, @city stays.");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], Part::Text("Hear ".into()));
        assert!(matches!(&parts[1], Part::Audio(w) if &w[..4] == b"RIFF"));
        assert_eq!(parts[2], Part::Text(" and see (no the camera's latest picture yet). Mail me@mic_10s, @city stays.".into()));
        assert_eq!(m.parts("No media here"), vec![Part::Text("No media here".into())]);
    }

    #[test]
    fn the_mic_keeps_ten_seconds_and_a_turn_starts_afresh() {
        let m = Media::new(100);
        m.mic(&[0.1; 800]);
        m.mic(&[0.2; 800]);
        assert_eq!(lock(&m.mic).len(), 1_000);
        assert_eq!(lock(&m.mic).front(), Some(&0.1));
        m.turn(&[0.3; 50]);
        m.turn_started();
        m.turn(&[0.4; 20]);
        assert_eq!(*lock(&m.turn), vec![0.4; 20]);
    }

    #[test]
    fn the_camera_gives_its_latest_and_one_a_second() {
        let m = Media::new(16_000);
        let t0 = Instant::now();
        for i in 0..14u8 {
            m.camera_at(t0 + Duration::from_millis(500 * i as u64), vec![i]);
        }
        let now = t0 + Duration::from_millis(6_600);
        assert_eq!(m.take("camera_now", now), vec![Part::Image(vec![13])]);
        let five: Vec<u8> = m.take("camera_5s", now).into_iter().map(|p| if let Part::Image(j) = p { j[0] } else { 0 }).collect();
        assert_eq!(five, [5, 7, 9, 11, 13], "the latest of each second, oldest first");
        assert!(m.take("camera_now", now + Duration::from_secs(4)).is_empty(), "a stopped camera has no picture now");
    }
}
