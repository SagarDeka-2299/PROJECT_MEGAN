//! # `audio::accumulator` — AudioAccumulator & Clause
//!
//! Two accumulators that mirror the Python `Accumulator` hierarchy:
//!
//! - [`AudioAccumulator`] — fixed-size i16 byte chunker (replaces `AudioBytesAccumulatorFixedSize`)
//! - [`Clause`]       — sentence-boundary string chunker (replaces `StrAccumulator`)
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

        loop {
            // ── Hard-cap path ──────────────────────────────────────────────
            if self.buffer.len() >= self.max_len {
                // Split at the last space before `max_len`; the cut is snapped
                // to a char boundary so multi-byte text (emoji, Devanagari…)
                // can never be sliced mid-character.
                let mut cap = self.max_len;
                while !self.buffer.is_char_boundary(cap) {
                    cap -= 1;
                }
                let split_at = match self.buffer[..cap].rfind(' ') {
                    Some(i) if i > 0 => i,
                    // No space: cut at the boundary, but always make progress
                    // (at least one whole character).
                    _ if cap > 0 => cap,
                    _ => self.buffer.chars().next().map_or(0, char::len_utf8),
                };
                let sentence: String = self.buffer.drain(..split_at).collect();
                // Trim leading space left after drain
                if self.buffer.starts_with(' ') {
                    self.buffer.remove(0);
                }
                if !sentence.trim().is_empty() {
                    sentences.push(sentence);
                }
                continue; // check if buffer still exceeds max
            }

            // ── Punctuation path (only after min_len) ────────────────────
            if self.buffer.len() < self.min_len {
                break;
            }
            if let Some(pos) = self.buffer.find(SENTENCE_ENDS) {
                let sentence: String = self.buffer.drain(..=pos).collect();
                if !sentence.trim().is_empty() {
                    sentences.push(sentence);
                }
                // continue to check for more sentence endings
            } else {
                break;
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

// ── Unit Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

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
}
