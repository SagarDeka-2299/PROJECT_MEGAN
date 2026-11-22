//! # `stages::ledger` — what the user actually heard
//!
//! One ledger per assistant turn. Oracle records every generated sentence,
//! Echo records when each piece of synthesized audio is (estimated to be)
//! audible, Chorus records when synthesis is finished. On barge-in the Oracle
//! asks the ledger for the **heard prefix** at that instant, so memory stores
//! what the user heard — not words they never got to hear — plus the
//! unspoken rest.
//!
//! The heard point is a position in each sentence's own audio; with the
//! TTS's word timings it maps to the last word that **finished** playing
//! (without timings: proportionally, cut at a word — or, while its audio is
//! still streaming, at a typical speaking rate, since a live reply's text
//! runs ahead of its audio). A held-and-resumed
//! sentence keeps what was heard before the hold even while its rewound
//! audio replays.

use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use crate::traits::Word;

/// Speaking rate for a heard point without timings while the audio still
/// streams.
// ponytail: one fixed rate (~15 chars/s of English speech); learn it from finished replies if voices vary.
const CHARS_PER_SEC: f64 = 15.0;

#[derive(Debug)]
struct Sentence {
    text: String,
    /// Timings in this sentence's audio (empty: the TTS reported none).
    words: Vec<Word>,
    /// Its audio so far.
    dur: Duration,
    /// Audio heard before a hold (the replay after it starts earlier).
    heard: Duration,
    /// A live reply's stream: more text joined it after it began.
    growing: bool,
}

/// A stretch of a sentence's audio, audible from `start`.
#[derive(Debug)]
struct Piece {
    sentence: usize,
    /// Where in the sentence's audio it begins.
    offset: Duration,
    dur: Duration,
    start: Instant,
}

impl Piece {
    fn end(&self) -> Instant {
        self.start + self.dur
    }
}

#[derive(Debug, Default)]
struct Inner {
    generated: Vec<String>,
    sentences: Vec<Sentence>,
    pieces: Vec<Piece>,
    /// Pieces the Chorus handed to playback, and pieces Echo has scheduled.
    queued: usize,
    scheduled: usize,
    synth_done: bool,
    /// Voiced over a live TTS session: no word timings, ever.
    live: bool,
}

impl Inner {
    /// How far into sentence `i`'s audio the user has heard at `now`.
    fn position(&self, i: usize, now: Instant) -> Duration {
        let played = self.pieces.iter().filter(|p| p.sentence == i && now > p.start).map(|p| p.offset + (now - p.start).min(p.dur));
        played.fold(self.sentences[i].heard, Duration::max)
    }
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

    /// Chorus: one more segment is on its way to playback.
    pub fn queued(&self) {
        self.lock().queued += 1;
    }

    /// Echo: `text` becomes audible at `start` for `dur`; `words`: its
    /// timings so far.
    pub fn scheduled(&self, text: &str, start: Instant, dur: Duration, words: Vec<Word>) {
        let mut g = self.lock();
        let sentence = g.sentences.len();
        // Its end kept as sent: a live reply's next text may begin right after a space.
        g.sentences.push(Sentence { text: text.trim_start().to_string(), words, dur, heard: Duration::ZERO, growing: false });
        g.pieces.push(Piece { sentence, offset: Duration::ZERO, dur, start });
        g.scheduled += 1;
        drop(g);
        self.changed.notify_one();
    }

    /// Echo: the next streamed piece of the sentence scheduled last plays at
    /// `start` for `dur`; `words`: the sentence's timings so far (empty: no
    /// news).
    pub fn extended(&self, start: Instant, dur: Duration, words: Vec<Word>) {
        let mut g = self.lock();
        if let Some(sentence) = g.sentences.len().checked_sub(1) {
            let s = &mut g.sentences[sentence];
            let offset = s.dur;
            s.dur += dur;
            if !words.is_empty() {
                s.words = words;
            }
            g.pieces.push(Piece { sentence, offset, dur, start });
        }
        g.scheduled += 1;
        drop(g);
        self.changed.notify_one();
    }

    /// Echo: more text joins the sentence scheduled last, exactly as sent
    /// (spaces included) — a live reply is one audio stream for all its
    /// sentences, its text growing as it is sent.
    pub fn append_text(&self, text: &str) {
        let mut g = self.lock();
        if let Some(s) = g.sentences.last_mut() {
            s.text.push_str(text);
            s.growing = true;
        }
        drop(g);
        self.changed.notify_one();
    }

    /// Echo: playback was held at `cut` and resumes replaying from what was
    /// audible at `from` (≤ `cut`: the rewind), `shift` later. What was heard
    /// up to the cut stays heard; audio from `from` on plays `shift` later.
    pub fn resumed(&self, cut: Instant, from: Instant, shift: Duration) {
        let mut g = self.lock();
        for i in 0..g.sentences.len() {
            g.sentences[i].heard = g.position(i, cut);
        }
        let mut pieces = Vec::with_capacity(g.pieces.len() + 1);
        for p in g.pieces.drain(..) {
            if p.end() <= from {
                pieces.push(p);
            } else if p.start >= from {
                pieces.push(Piece { start: p.start + shift, ..p });
            } else {
                let played = from - p.start;
                pieces.push(Piece { dur: played, ..p });
                pieces.push(Piece { offset: p.offset + played, dur: p.dur - played, start: from + shift, ..p });
            }
        }
        g.pieces = pieces;
        drop(g);
        self.changed.notify_one();
    }

    /// Where a replay from `t` should start so no word is cut: the start of
    /// the word audible at `t` (`t` itself between words). `None`: nothing
    /// audible at `t`, or the TTS reported no timings.
    pub fn word_start(&self, t: Instant) -> Option<Instant> {
        let g = self.lock();
        let p = g.pieces.iter().find(|p| p.start <= t && t < p.end())?;
        let pos = p.offset + (t - p.start);
        let secs = |s: f32| Duration::from_secs_f32(s.max(0.0));
        let w = g.sentences[p.sentence].words.iter().rev().find(|w| secs(w.start) <= pos)?;
        if pos >= secs(w.end) {
            return Some(t); // between words: already a clean place
        }
        // The piece of the sentence where that word begins (maybe an earlier one).
        let at = secs(w.start);
        let q = g.pieces.iter().find(|q| q.sentence == p.sentence && q.offset <= at && at < q.offset + q.dur)?;
        Some(q.start + (at - q.offset))
    }

    /// Chorus: this reply is voiced live (one stream, no word timings).
    pub fn set_live(&self) {
        self.lock().live = true;
    }

    /// Whether the heard point at `t` is exact: the sentence playing then has
    /// word timings, or `t` falls between sentences. A live reply (no
    /// timings) or a TTS without them only gives an estimate.
    pub fn exact_at(&self, t: Instant) -> bool {
        let g = self.lock();
        if g.live {
            return false;
        }
        match g.pieces.iter().filter(|p| p.start <= t).max_by_key(|p| p.start) {
            None => true,
            Some(p) => {
                let s = &g.sentences[p.sentence];
                !s.words.is_empty() || (!s.growing && t >= p.end())
            }
        }
    }

    /// Chorus: no more segments will be scheduled for this turn.
    pub fn synth_finished(&self) {
        self.lock().synth_done = true;
        self.changed.notify_one();
    }

    /// `Some(end of the last scheduled audio)` once synthesis is finished and
    /// Echo has scheduled every segment it was handed (`Some(now)` if nothing
    /// was ever scheduled); `None` while still running. Without the second
    /// condition a turn settles when the *scheduled* audio ends while later
    /// sentences still wait in the playback queue — and memory loses them.
    pub fn playback_end(&self) -> Option<Instant> {
        let g = self.lock();
        (g.synth_done && g.scheduled >= g.queued).then(|| g.pieces.iter().map(Piece::end).max().unwrap_or_else(Instant::now))
    }

    pub fn full_text(&self) -> String {
        self.lock().generated.join(" ")
    }

    /// `(heard, unspoken)` at instant `now`. A sentence in progress
    /// contributes the words that finished playing.
    pub fn split_at(&self, now: Instant) -> (String, String) {
        let g = self.lock();
        let mut heard: Vec<String> = Vec::new();
        for (i, s) in g.sentences.iter().enumerate() {
            let pos = g.position(i, now);
            // All of a sentence's audio played → all of it was heard. Before
            // its audio is complete (playback caught up with the stream) only
            // the words that finished count.
            let complete = i + 1 < g.sentences.len() || g.synth_done;
            let (head, rest) = if !complete && (s.growing || g.live) && s.words.is_empty() {
                // A live reply still streaming: its text may be ahead of its audio.
                let chars = s.text.chars().count().max(1) as f64;
                split_words(&s.text, pos.as_secs_f64() * CHARS_PER_SEC / chars)
            } else if pos >= s.dur && (complete || s.words.is_empty()) {
                (s.text.clone(), String::new())
            } else if !s.words.is_empty() {
                first_words(&s.text, s.words.iter().filter(|w| f64::from(w.end) <= pos.as_secs_f64()).count())
            } else {
                split_words(&s.text, pos.as_secs_f64() / s.dur.as_secs_f64().max(1e-9))
            };
            heard.push(head);
            if !rest.is_empty() {
                break;
            }
        }
        // Compared word by word: a live reply's text keeps the LLM's own spacing.
        let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        let heard = words(&heard.join(" "));
        let full = words(&g.generated.join(" "));
        let unspoken = match full.strip_prefix(heard.as_str()) {
            Some(rest) => rest.trim().to_string(),
            None => full, // segmentation drifted — keep everything rather than lose it
        };
        (heard, unspoken)
    }
}

/// Split `text` after its `n`th spoken word: `(heard, rest)`. `[tags]` are
/// not spoken words (TTS timings leave them out) and stay with the words
/// they precede.
// ponytail: one TTS word per whitespace token; a number the TTS reads as
// several words ("42" → "forty two") shifts the cut by a word.
fn first_words(text: &str, n: usize) -> (String, String) {
    if n == 0 {
        return (String::new(), text.trim().to_string());
    }
    let (mut count, mut in_tag, mut in_phonemes) = (0, false, false);
    let mut at = 0;
    for (i, token) in text.split_whitespace().map(|t| (t.as_ptr() as usize - text.as_ptr() as usize, t)) {
        if count == n {
            break;
        }
        let tag = in_tag || token.starts_with('[');
        in_tag = tag && !token.contains(']');
        let was_in_phonemes = in_phonemes;
        in_phonemes = (in_phonemes || token.contains("<|phoneme_start|>")) && !token.contains("<|phoneme_end|>");
        if !tag && !was_in_phonemes && token.chars().any(char::is_alphanumeric) {
            count += 1;
        }
        at = i + token.len();
    }
    if count < n {
        return (text.trim().to_string(), String::new());
    }
    (text[..at].trim().to_string(), text[at..].trim().to_string())
}

/// Split `text` at the last word boundary within the first `frac` of it:
/// `(heard, rest)`.
fn split_words(text: &str, frac: f64) -> (String, String) {
    let n = (text.chars().count() as f64 * frac.clamp(0.0, 1.0)) as usize;
    let at = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    match text[..at].rfind(' ') {
        Some(space) => (text[..space].trim().to_string(), text[space..].trim().to_string()),
        None => (String::new(), text.trim().to_string()),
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
        l.scheduled("Hello there.", t0, Duration::from_secs(1), vec![]);
        l.scheduled("The weather today is sunny and warm.", t0 + Duration::from_secs(1), Duration::from_secs(2), vec![]);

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
        l.scheduled("a", t0, Duration::from_secs(2), vec![]);
        assert!(l.playback_end().is_none());
        l.synth_finished();
        assert_eq!(l.playback_end(), Some(t0 + Duration::from_secs(2)));
    }

    #[test]
    fn playback_end_waits_for_every_queued_segment() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.queued();
        l.queued();
        l.scheduled("first", t0, Duration::from_secs(2), vec![]);
        l.synth_finished(); // the second segment is still in Echo's queue
        assert!(l.playback_end().is_none(), "must not settle on the first segment's end");
        l.scheduled("second", t0 + Duration::from_secs(2), Duration::from_secs(3), vec![]);
        assert_eq!(l.playback_end(), Some(t0 + Duration::from_secs(5)));
        assert_eq!(l.split_at(t0 + Duration::from_secs(5)).0, "first second");
    }

    #[test]
    fn a_resumed_pause_shifts_what_follows_and_splits_the_sentence_at_the_cut() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.generated("one two three four");
        l.generated("five six");
        l.queued();
        l.queued();
        l.scheduled("one two three four", t0, Duration::from_secs(2), vec![]);
        l.scheduled("five six", t0 + Duration::from_secs(2), Duration::from_secs(1), vec![]);
        l.synth_finished();
        // Held 1 s in (half of the first sentence), resumed after a 4 s pause.
        l.resumed(t0 + Duration::from_secs(1), t0 + Duration::from_secs(1), Duration::from_secs(4));
        assert_eq!(l.playback_end(), Some(t0 + Duration::from_secs(7)), "everything after the cut plays 4 s later");
        assert_eq!(l.split_at(t0 + Duration::from_secs(3)).0, "one two", "during the pause only the head was heard");
        assert_eq!(l.split_at(t0 + Duration::from_secs(6)).0, "one two three four", "the rest of the sentence played after the pause");
        assert_eq!(l.split_at(t0 + Duration::from_secs(7)), ("one two three four five six".to_string(), String::new()));
    }

    #[test]
    fn a_streamed_sentence_is_one_spoken_span_across_its_pieces() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.generated("one two three four");
        l.queued();
        l.queued();
        l.scheduled("one two three four", t0, Duration::from_secs(1), vec![]);
        l.synth_finished();
        assert!(l.playback_end().is_none(), "second piece not scheduled yet");
        l.extended(t0 + Duration::from_secs(1), Duration::from_secs(1), vec![]);
        assert_eq!(l.playback_end(), Some(t0 + Duration::from_secs(2)));
        // Halfway through the two pieces: half the words were heard.
        assert_eq!(l.split_at(t0 + Duration::from_millis(1100)), ("one two".to_string(), "three four".to_string()));
    }

    #[test]
    fn a_replay_starts_on_a_word_not_inside_one() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.scheduled("Hello brave world", t0, Duration::from_millis(1200), vec![w("Hello", 0.0, 0.4), w("brave", 0.45, 0.8), w("world", 0.85, 1.2)]);
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // Word timings are f32 seconds: equal to the millisecond.
        let ms = |t: Option<Instant>| t.map(|t| ((t - t0).as_secs_f64() * 1000.0).round() as u64);
        assert_eq!(ms(l.word_start(at(600))), Some(450), "inside \"brave\": back to its start");
        assert_eq!(ms(l.word_start(at(420))), Some(420), "between words: already clean");
        assert_eq!(l.word_start(at(2000)), None, "nothing audible then");
        // After a resume the replayed piece is later: the word's start moves with it.
        l.resumed(at(700), at(300), Duration::from_millis(1000));
        assert_eq!(ms(l.word_start(at(1600))), Some(1450), "the replayed \"brave\" begins 1 s later");
    }

    fn w(text: &str, start: f32, end: f32) -> Word {
        Word { text: text.into(), start, end }
    }

    #[test]
    fn with_timings_only_words_that_finished_playing_were_heard() {
        let l = Ledger::default();
        l.generated("[happy] Hello there, how are you today?");
        l.generated("Fine.");
        let t0 = Instant::now();
        let words = vec![w("Hello", 0.0, 0.3), w("there", 0.3, 0.7), w("how", 0.9, 1.1), w("are", 1.1, 1.3), w("you", 1.3, 1.5), w("today", 1.5, 2.0)];
        l.scheduled("[happy] Hello there, how are you today?", t0, Duration::from_secs(2), words);
        let at = |ms| l.split_at(t0 + Duration::from_millis(ms));
        assert_eq!(at(200).0, "", "\"Hello\" is still playing");
        assert_eq!(at(750), ("[happy] Hello there,".into(), "how are you today? Fine.".into()));
        assert_eq!(at(1_450).0, "[happy] Hello there, how are", "\"you\" ends at 1.5 s");
        assert_eq!(at(2_000).0, "[happy] Hello there, how are you today?");
    }

    #[test]
    fn a_sentence_still_streaming_counts_only_finished_words() {
        let l = Ledger::default();
        l.generated("one two three four");
        l.queued();
        l.queued();
        let t0 = Instant::now();
        // The first piece (1 s) knows two words; playback catches up with the stream.
        l.scheduled("one two three four", t0, Duration::from_secs(1), vec![w("one", 0.0, 0.4), w("two", 0.4, 0.9)]);
        assert_eq!(l.split_at(t0 + Duration::from_millis(1_500)).0, "one two", "all played audio, but the sentence goes on");
        l.extended(t0 + Duration::from_secs(2), Duration::from_secs(1), vec![w("one", 0.0, 0.4), w("two", 0.4, 0.9), w("three", 1.0, 1.4), w("four", 1.4, 1.9)]);
        assert_eq!(l.split_at(t0 + Duration::from_millis(2_500)).0, "one two three");
        l.synth_finished();
        assert_eq!(l.split_at(t0 + Duration::from_secs(3)).0, "one two three four");
    }

    #[test]
    fn a_rewound_resume_replays_but_never_unhears() {
        let l = Ledger::default();
        l.generated("a b c d e f g h");
        let t0 = Instant::now();
        let words = (0..8).map(|i| w(&((b'a' + i) as char).to_string(), i as f32 * 0.5, i as f32 * 0.5 + 0.5)).collect();
        l.scheduled("a b c d e f g h", t0, Duration::from_secs(4), words);
        l.synth_finished();
        // Held at 2 s ("a b c d" heard), resumed 3 s later rewound by 1 s:
        // audio from 1 s ("c") replays from t0 + 5 s.
        let (cut, from) = (t0 + Duration::from_secs(2), t0 + Duration::from_secs(1));
        l.resumed(cut, from, Duration::from_secs(4));
        assert_eq!(l.split_at(t0 + Duration::from_secs(4)).0, "a b c d", "during the pause");
        assert_eq!(l.split_at(t0 + Duration::from_millis(5_500)).0, "a b c d", "the replay has not passed the cut yet");
        assert_eq!(l.split_at(t0 + Duration::from_millis(6_500)).0, "a b c d e", "the replay is past the cut: 2.5 s of audio");
        assert_eq!(l.playback_end(), Some(t0 + Duration::from_secs(8)), "3 s left from the 1 s mark, starting at 5 s");
    }

    #[test]
    fn first_words_skips_tags_and_keeps_punctuation() {
        assert_eq!(first_words("[in a hurry tone] Go now, please!", 2), ("[in a hurry tone] Go now,".into(), "please!".into()));
        assert_eq!(first_words("Yes — sure.", 1), ("Yes".into(), "— sure.".into()));
        assert_eq!(first_words("Yes — sure.", 5), ("Yes — sure.".into(), String::new()));
        assert_eq!(first_words("[sighing] Okay.", 0), (String::new(), "[sighing] Okay.".into()));
    }

    #[test]
    fn a_live_reply_ahead_of_its_audio_counts_what_could_have_been_said() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.scheduled("One two three four.", t0, Duration::from_secs(1), vec![]);
        // Two more sentences sent to the live TTS; only 1 s of audio so far.
        l.append_text(" Five six seven eight nine ten.");
        l.append_text(" Eleven twelve.");
        let (heard, _) = l.split_at(t0 + Duration::from_secs(5));
        assert_eq!(heard, "One two three", "1 s at ~15 chars/s, not the whole text");
        l.extended(t0 + Duration::from_secs(1), Duration::from_secs(3), vec![]);
        l.synth_finished();
        let (heard, rest) = l.split_at(t0 + Duration::from_secs(5));
        assert_eq!((heard.as_str(), rest.as_str()), ("One two three four. Five six seven eight nine ten. Eleven twelve.", ""), "all of it played");
    }

    #[test]
    fn a_live_reply_never_has_an_exact_split_point() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.set_live();
        l.scheduled("Sure. The famous version is the double-slit experiment.", t0, Duration::from_secs(1), vec![]);
        assert!(!l.exact_at(t0 + Duration::from_millis(500)), "inside its audio");
        assert!(!l.exact_at(t0 + Duration::from_secs(3)), "past its audio so far: more may still come");
        let plain = Ledger::default();
        plain.scheduled("One sentence.", t0, Duration::from_secs(1), vec![]);
        assert!(plain.exact_at(t0 + Duration::from_secs(2)), "between sentences of a reply voiced sentence by sentence");
    }
}
