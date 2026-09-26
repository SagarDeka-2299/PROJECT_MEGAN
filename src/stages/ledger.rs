//! # `stages::ledger` — what the user actually heard
//!
//! One ledger per assistant turn. Oracle records every generated sentence,
//! Echo records when each synthesized segment is (estimated to be) audible,
//! Chorus records when synthesis is finished. On barge-in the Oracle asks the
//! ledger for the **heard prefix** at that instant, so memory stores what the
//! user heard — not words they never got to hear — plus the unspoken rest.

use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

#[derive(Debug)]
struct Spoken {
    text: String,
    start: Instant,
    dur: Duration,
}

#[derive(Debug, Default)]
struct Inner {
    generated: Vec<String>,
    spoken: Vec<Spoken>,
    synth_done: bool,
}

/// Shared by the Oracle, Chorus and Echo work of one turn.
#[derive(Debug, Default)]
pub struct Ledger {
    inner: Mutex<Inner>,
    /// Pinged on every update so the Oracle can re-evaluate settlement.
    pub changed: Notify,
}

impl Ledger {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Oracle: one sentence was generated.
    pub fn generated(&self, sentence: &str) {
        let s = sentence.trim();
        if !s.is_empty() {
            self.lock().generated.push(s.to_string());
        }
    }

    /// Echo: `text` becomes audible at `start` for `dur`.
    pub fn scheduled(&self, text: &str, start: Instant, dur: Duration) {
        self.lock().spoken.push(Spoken { text: text.trim().to_string(), start, dur });
        self.changed.notify_one();
    }

    /// Chorus: no more segments will be scheduled for this turn.
    pub fn synth_finished(&self) {
        self.lock().synth_done = true;
        self.changed.notify_one();
    }

    /// `Some(end of the last scheduled audio)` once synthesis is finished
    /// (`Some(now)` if nothing was ever scheduled); `None` while still running.
    pub fn playback_end(&self) -> Option<Instant> {
        let g = self.lock();
        g.synth_done
            .then(|| g.spoken.iter().map(|s| s.start + s.dur).max().unwrap_or_else(Instant::now))
    }

    pub fn full_text(&self) -> String {
        self.lock().generated.join(" ")
    }

    /// `(heard, unspoken)` at instant `now`. A segment in progress contributes
    /// the words played so far (proportional to elapsed time, cut at a word).
    pub fn split_at(&self, now: Instant) -> (String, String) {
        let g = self.lock();
        let mut heard: Vec<String> = Vec::new();
        for s in &g.spoken {
            if now >= s.start + s.dur {
                heard.push(s.text.clone());
            } else if now > s.start {
                let frac = (now - s.start).as_secs_f64() / s.dur.as_secs_f64().max(1e-9);
                let n = (s.text.chars().count() as f64 * frac) as usize;
                let cut: String = s.text.chars().take(n).collect();
                if let Some(word_end) = cut.rfind(' ') {
                    heard.push(cut[..word_end].to_string());
                }
                break;
            } else {
                break;
            }
        }
        let heard = heard.join(" ").trim().to_string();
        let full = g.generated.join(" ");
        let unspoken = match full.strip_prefix(heard.as_str()) {
            Some(rest) => rest.trim().to_string(),
            None => full, // segmentation drifted — keep everything rather than lose it
        };
        (heard, unspoken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heard_prefix_follows_playback_time() {
        let l = Ledger::default();
        for s in ["Hello there.", "The weather today is sunny and warm.", "Anything else?"] {
            l.generated(s);
        }
        let t0 = Instant::now();
        l.scheduled("Hello there.", t0, Duration::from_secs(1));
        l.scheduled("The weather today is sunny and warm.", t0 + Duration::from_secs(1), Duration::from_secs(2));

        let (heard, rest) = l.split_at(t0 + Duration::from_millis(250));
        assert_eq!(heard, "", "no whole word played yet");
        assert!(rest.starts_with("Hello"));

        let (heard, _) = l.split_at(t0 + Duration::from_millis(500));
        assert_eq!(heard, "Hello");

        let (heard, rest) = l.split_at(t0 + Duration::from_millis(2_000));
        assert!(heard.starts_with("Hello there. The weather"), "{heard}");
        assert!(!heard.contains("warm"));
        assert!(rest.ends_with("Anything else?"), "{rest}");

        let (heard, rest) = l.split_at(t0 + Duration::from_secs(10));
        assert_eq!(heard, "Hello there. The weather today is sunny and warm.");
        assert_eq!(rest, "Anything else?");
    }

    #[test]
    fn playback_end_only_after_synthesis_finished() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.scheduled("a", t0, Duration::from_secs(2));
        assert!(l.playback_end().is_none());
        l.synth_finished();
        assert_eq!(l.playback_end(), Some(t0 + Duration::from_secs(2)));
    }
}
