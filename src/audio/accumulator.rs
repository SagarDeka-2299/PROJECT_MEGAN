//! # `audio::accumulator` — AudioAccumulator & Clause
//!
//! Accumulators that mirror the Python `Accumulator` hierarchy:
//!
//! - [`AudioAccumulator`] — fixed-size i16 byte chunker (replaces `AudioBytesAccumulatorFixedSize`)
//! - the **text accumulator** (replaces `StrAccumulator`): one rule for where
//!   a chunk of LLM text ends ([`cut_point`]), with two front-ends for the
//!   two kinds of voice:
//!   - [`Clause`] — for a voice that takes **whole chunks** (a batch API, a
//!     local TTS): the accumulator holds the text and hands out each chunk.
//!   - [`Chunker`] — for a voice that **streams** and buffers on its side:
//!     every piece of text goes on at once, and the accumulator only says
//!     where a chunk ends ([`Piece::Cut`]: flush there).
//!
//! **CLAUSE — Chunked LLM-token Aggregation & Utterance Sentence Emitter.**
//! It curates the raw LLM token stream into clean, TTS-ready sentences, holding
//! tokens back until a punctuation boundary (with min/max-length guards) so the
//! synthesizer never receives a fragment too short or a chunk too long.

// ── AudioAccumulator ─────────────────────────────────────────────────────────

/// Fixed-size i16 PCM byte accumulator.
///
/// Collects raw bytes from the input stream and emits exactly `chunk_size`
/// bytes at a time to the provided async callback.  Upon [`manual_flush`],
/// any remaining bytes are zero-padded to `chunk_size` and emitted.
///
/// This replaces Python's `AudioBytesAccumulatorFixedSize`.
pub struct AudioAccumulator {
    /// Target bytes per emitted chunk.
    chunk_size: usize,
    /// Internal staging buffer.
    buffer: Vec<u8>,
}

impl AudioAccumulator {
    /// Create a new accumulator for chunks of exactly `chunk_size` bytes.
    ///
    /// # Panics
    /// Panics if `chunk_size == 0`.
    pub fn new(chunk_size: usize) -> Self {
        assert!(chunk_size > 0, "AudioAccumulator chunk_size must be > 0");
        Self {
            chunk_size,
            buffer: Vec::with_capacity(chunk_size * 2),
        }
    }

    /// Push `data` into the accumulator.  Returns a `Vec` of complete chunks
    /// (each exactly `chunk_size` bytes) that are ready for downstream
    /// processing.  No allocation is performed if no overflow occurs.
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut ready = Vec::new();
        while self.buffer.len() >= self.chunk_size {
            let chunk: Vec<u8> = self.buffer.drain(..self.chunk_size).collect();
            ready.push(chunk);
        }
        ready
    }

    /// Force-flush any remaining bytes as a zero-padded chunk.
    /// Returns `None` if the buffer is already empty.
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        if self.buffer.is_empty() {
            return None;
        }
        let mut chunk = std::mem::take(&mut self.buffer);
        // Zero-pad to chunk_size
        chunk.resize(self.chunk_size, 0u8);
        Some(chunk)
    }

    /// Number of bytes currently staged.
    #[inline]
    pub fn buffered_bytes(&self) -> usize {
        self.buffer.len()
    }
}

// ── Clause ────────────────────────────────────────────────────────────────

/// Sentence-boundary string accumulator — the **Clause**.
///
/// Collects LLM token strings and emits complete "sentences" when a
/// sentence-ending character (`.`, `!`, `?`, `;`, `,`) is found after
/// the minimum length threshold.
///
/// An additional `max_len` hard cap ensures that a runaway LLM output
/// (e.g. a code block without punctuation) is still chunked at a word
/// boundary, preventing excessively long TTS calls.
///
/// # Improvement
/// This adds `max_len` guard not present in the Python implementation
/// (see ARCHITECTURE.md §7.3).
pub struct Clause {
    /// Minimum character count before punctuation triggers an emit.
    min_len: usize,
    /// Hard cap: emit at word boundary once this length is exceeded.
    max_len: usize,
    /// Internal staging string.
    buffer: String,
}

/// Sentence-ending punctuation characters recognised by Clause.
const SENTENCE_ENDS: &[char] = &['.', '!', '?', ';', ','];

/// Where the first chunk of `buffer` ends, by the accumulator's rule:
/// `(end, skip)` — the chunk is `buffer[..end]`, then `skip` bytes (a space
/// at a hard cut) belong to neither chunk; `None`: no chunk is complete yet.
///
/// - Past `max_len`: cut at the last space before it (snapped to a char
///   boundary, always at least one character).
/// - From `min_len` on: cut after the first of `. ! ? ; ,` that is not inside
///   voice markup (`[a direction, with commas]`, `<whisper>…</whisper>`): a
///   voice speaks each cut part on its own.
pub fn cut_point(buffer: &str, min_len: usize, max_len: usize) -> Option<(usize, usize)> {
    if buffer.len() >= max_len {
        let mut cap = max_len;
        while !buffer.is_char_boundary(cap) {
            cap -= 1;
        }
        let end = match buffer[..cap].rfind(' ') {
            Some(i) if i > 0 => i,
            _ if cap > 0 => cap,
            _ => buffer.chars().next().map_or(0, char::len_utf8),
        };
        return Some((end, usize::from(buffer[end..].starts_with(' '))));
    }
    if buffer.len() < min_len {
        return None;
    }
    // A part is never shorter than `min_len`: this voice can run on, babbling for most of a minute, given fragments.
    buffer.match_indices(SENTENCE_ENDS).map(|(pos, _)| pos).find(|&pos| pos + 1 >= min_len && !in_markup(&buffer[..pos])).map(|pos| (pos + 1, 0))
}

/// Whether `text` ends inside voice markup it opened.
fn in_markup(text: &str) -> bool {
    if text.rfind('[') > text.rfind(']') {
        return true;
    }
    let (mut open, mut rest) = (0usize, text);
    while let Some(at) = rest.find('<') {
        let tail = &rest[at + 1..];
        let Some(end) = tail.find('>') else { break };
        let name = &tail[..end];
        if name == "|phoneme_start|" {
            open += 1;
        } else if name == "|phoneme_end|" {
            open = open.saturating_sub(1);
        } else if let Some(closing) = name.strip_prefix('/') {
            if closing.chars().all(char::is_alphabetic) {
                open = open.saturating_sub(1);
            }
        } else if !name.is_empty() && name.chars().all(char::is_alphabetic) {
            open += 1;
        }
        rest = &tail[end + 1..];
    }
    open > 0
}

impl Clause {
    /// Create a new Clause with the given `min_len` and `max_len`.
    ///
    /// # Panics
    /// Panics if `min_len >= max_len`.
    pub fn new(min_len: usize, max_len: usize) -> Self {
        debug_assert!(min_len < max_len, "Spec::validate guarantees min_len < max_len");
        let max_len = max_len.max(min_len + 1);
        Self {
            min_len,
            max_len,
            buffer: String::new(),
        }
    }

    /// Push a token string into the filter.  Returns zero or more complete
    /// sentences that are ready to be spoken by the TTS engine.
    ///
    /// Sentences are emitted one at a time (the token may trigger multiple
    /// splits if it's long and contains several sentence boundaries).
    pub fn push(&mut self, token: &str) -> Vec<String> {
        self.buffer.push_str(token);
        let mut sentences = Vec::new();
        while let Some((end, skip)) = cut_point(&self.buffer, self.min_len, self.max_len) {
            let sentence: String = self.buffer.drain(..end).collect();
            self.buffer.drain(..skip);
            if !sentence.trim().is_empty() {
                sentences.push(sentence);
            }
        }
        sentences
    }

    /// Flush any remaining buffered text as a final sentence.
    /// Returns `None` if the buffer is empty or whitespace-only.
    pub fn flush(&mut self) -> Option<String> {
        let s = self.buffer.trim().to_string();
        self.buffer.clear();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }

}

// ── Chunker ──────────────────────────────────────────────────────────────

/// What the [`Chunker`] makes of the text pushed into it, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Text to send on now (all of it, in order, is exactly the input).
    Text(String),
    /// A chunk ends here: a streaming voice flushes; a chunk voice would send
    /// what it collected since the last cut.
    Cut,
}

/// The text accumulator for a voice that streams: the same rule as
/// [`Clause`] ([`cut_point`]), but nothing is held back — each push comes
/// out as [`Piece::Text`] at once, split where a chunk ends, with a
/// [`Piece::Cut`] there.
pub struct Chunker {
    min_len: usize,
    max_len: usize,
    /// The text since the last cut (already handed out as `Text`).
    buffer: String,
}

impl Chunker {
    pub fn new(min_len: usize, max_len: usize) -> Self {
        Self { min_len, max_len: max_len.max(min_len + 1), buffer: String::new() }
    }

    pub fn push(&mut self, text: &str) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut sent = self.buffer.len(); // bytes of the buffer already handed out
        self.buffer.push_str(text);
        while let Some((end, skip)) = cut_point(&self.buffer, self.min_len, self.max_len) {
            // A cut ends all that has gone out, however far past `end`: never
            // inside a cue, or the voice reads half of it aloud and can run on.
            if in_markup(&self.buffer[..sent]) {
                break;
            }
            if sent < end {
                out.push(Piece::Text(self.buffer[sent..end].to_string()));
            }
            if !self.buffer[..end].trim().is_empty() {
                out.push(Piece::Cut);
            }
            let after = end + skip;
            if sent < after && skip > 0 {
                out.push(Piece::Text(self.buffer[sent.max(end)..after].to_string())); // the space at a hard cut still goes on
            }
            self.buffer.drain(..after);
            sent = sent.saturating_sub(after);
        }
        if sent < self.buffer.len() {
            out.push(Piece::Text(self.buffer[sent..].to_string()));
        }
        out
    }

    /// The end of the text: a last `Cut` if anything is left since the last one.
    pub fn finish(&mut self) -> Option<Piece> {
        let left = !self.buffer.trim().is_empty();
        self.buffer.clear();
        left.then_some(Piece::Cut)
    }
}

// ── Unit Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// The stream as the voice gets it: what each cut ends.
    fn flushed(tokens: &[&str]) -> Vec<String> {
        let mut c = Chunker::new(20, 150);
        let (mut all, mut part) = (Vec::new(), String::new());
        let mut pieces: Vec<Piece> = tokens.iter().flat_map(|t| c.push(t)).collect();
        pieces.extend(c.finish());
        for piece in pieces {
            match piece {
                Piece::Text(t) => part.push_str(&t),
                Piece::Cut => all.push(std::mem::take(&mut part)),
            }
        }
        all
    }

    #[test]
    fn a_short_sentence_before_a_cue_never_cuts_the_cue() {
        let got = flushed(&["Give me a moment.", " [", "chuck", "ling] Ha", ", ha", ", no problem, fifty it", " is. [w", "arm] So", " what day and time works", " for your demo?"]);
        println!("{got:#?}");
        for part in &got {
            assert_eq!(part.matches('[').count(), part.matches(']').count(), "cut inside a cue: {part:?} in {got:?}");
        }
        assert!(got[..got.len() - 1].iter().all(|part| part.trim().len() >= 20), "no fragments: {got:?}");
        assert_eq!(got.concat(), "Give me a moment. [chuckling] Ha, ha, no problem, fifty it is. [warm] So what day and time works for your demo?");
    }

    #[test]
    fn no_cut_inside_voice_markup() {
        fn cut(t: &str) -> Option<&str> {
            cut_point(t, 1, 500).map(|(end, _)| &t[..end])
        }
        assert_eq!(cut("[warm, amused] Hello, there."), Some("[warm, amused] Hello,"));
        assert_eq!(cut("<whisper>Go on, go on.</whisper> Fine."), Some("<whisper>Go on, go on.</whisper> Fine."));
        assert_eq!(cut("<whisper>Go on, go"), None, "the tag is still open");
        assert_eq!(cut("<|phoneme_start|>A, B<|phoneme_end|>."), Some("<|phoneme_start|>A, B<|phoneme_end|>."));
        assert_eq!(cut("if a < b, then"), Some("if a < b,"), "not markup");
    }

    // ── AudioAccumulator ─────────────────────────────────────────────────────

    #[test]
    fn audio_acc_emits_on_full_chunk() {
        let mut acc = AudioAccumulator::new(4);
        let chunks = acc.push(&[1, 2, 3, 4, 5]);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0], vec![1, 2, 3, 4]);
        assert_eq!(acc.buffered_bytes(), 1); // residual byte
    }

    #[test]
    fn audio_acc_flush_zero_pads() {
        let mut acc = AudioAccumulator::new(4);
        acc.push(&[1, 2]);
        let chunk = acc.flush().unwrap();
        assert_eq!(chunk, vec![1, 2, 0, 0]);
    }

    #[test]
    fn audio_acc_flush_empty_is_none() {
        let mut acc = AudioAccumulator::new(4);
        assert!(acc.flush().is_none());
    }

    // ── Clause ───────────────────────────────────────────────────────────

    #[test]
    fn cady_does_not_emit_before_min_len() {
        let mut f = Clause::new(20, 150);
        let result = f.push("Hi.");
        assert!(result.is_empty(), "should not emit until min_len reached");
    }

    #[test]
    fn cady_emits_on_punctuation_after_min_len() {
        let mut f = Clause::new(5, 150);
        // 10 chars then punctuation
        let result = f.push("Hello there.");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], "Hello there.");
    }

    #[test]
    fn cady_hard_cap_splits_at_word_boundary() {
        let mut f = Clause::new(5, 20);
        // push 25 chars without punctuation
        let result = f.push("one two three four five six");
        assert!(
            !result.is_empty(),
            "hard cap should have fired at max_len"
        );
        for sentence in &result {
            assert!(sentence.len() <= 20, "sentence exceeds max_len: {sentence}");
        }
    }

    #[test]
    fn hard_cap_never_splits_inside_a_multibyte_char() {
        // No spaces, 3- and 4-byte chars straddling max_len: must not panic.
        let mut f = Clause::new(5, 20);
        let mut out = f.push(&"नमस्ते🙂".repeat(10));
        out.extend(f.flush());
        assert_eq!(out.concat(), "नमस्ते🙂".repeat(10));
        let mut g = Clause::new(2, 7);
        let mut out = g.push("ab 🙂🙂🙂 cd");
        out.extend(g.flush());
        assert_eq!(out.concat().replace(' ', ""), "ab🙂🙂🙂cd");
    }

    #[test]
    fn cady_flush_returns_remainder() {
        let mut f = Clause::new(20, 150);
        f.push("Hello");
        let last = f.flush();
        assert_eq!(last, Some("Hello".to_string()));
        assert!(f.flush().is_none()); // buffer should be empty now
    }

    // ── Chunker ──────────────────────────────────────────────────────────

    /// The chunks a Chunker's output stands for: the text between cuts.
    fn chunks(pieces: &[Piece]) -> Vec<String> {
        let mut out = vec![String::new()];
        for p in pieces {
            match p {
                Piece::Text(t) => out.last_mut().unwrap().push_str(t),
                Piece::Cut => out.push(String::new()),
            }
        }
        out.into_iter().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect()
    }

    #[test]
    fn chunker_hands_out_all_text_at_once_and_cuts_where_clause_does() {
        let streams: [&[&str]; 4] = [
            &["Hello", " there", ", how are", " you today? I", " am fine.", " Bye"],
            &["Sure. ", "Here is a long line without any punctuation at all that keeps going and going past the cap"],
            &["नमस्ते दोस्त", ", आप कैसे", " हैं? 🙂🙂", " ठीक"],
            &["a.b.c.d.e.f.g.h.i.j.k.l.m.n.o.p.q.r.s.t.u.v.w.x.y.z"],
        ];
        for tokens in streams {
            let (mut chunker, mut clause) = (Chunker::new(10, 40), Clause::new(10, 40));
            let (mut pieces, mut sentences) = (Vec::new(), Vec::new());
            for t in tokens {
                let got = chunker.push(t);
                // Nothing held back: everything pushed so far has come out.
                pieces.extend(got);
                let text: String = pieces.iter().filter_map(|p| if let Piece::Text(t) = p { Some(t.as_str()) } else { None }).collect();
                let pushed: String = tokens[..=tokens.iter().position(|x| x == t).unwrap()].concat();
                assert_eq!(text, pushed, "every piece goes on at once, exactly");
                sentences.extend(clause.push(t));
            }
            pieces.extend(chunker.finish());
            sentences.extend(clause.flush());
            let sentences: Vec<String> = sentences.iter().map(|s| s.trim().to_string()).collect();
            assert_eq!(chunks(&pieces), sentences, "the same chunks as Clause: {tokens:?}");
        }
    }

    #[test]
    fn a_cut_inside_a_token_splits_it_there() {
        let mut c = Chunker::new(5, 150);
        assert_eq!(c.push("Hello there. And"), vec![Piece::Text("Hello there.".into()), Piece::Cut, Piece::Text(" And".into())]);
        assert_eq!(c.finish(), Some(Piece::Cut));
        assert_eq!(c.finish(), None);
    }
}
