//! # `traits::filler_bank` — FillerBank (the user's fillers, by sound)
//!
//! Short sounds the user makes over the assistant without taking the floor
//! ("mm-hmm", "okay", "haan"). A sound that matches one lets the assistant
//! keep talking instead of pausing for a barge-in. The bank learns both ways:
//! a missed sound system 1 names a filler is learned as a sound of it (or as a
//! new one); a match whose words turn out to be real speech is kept out.

use async_trait::async_trait;

/// A sound the bank matched: which filler, and how closely.
#[derive(Debug, Clone, PartialEq)]
pub struct FillerMatch {
    pub id: u64,
    pub text: String,
    pub score: f32,
}

#[async_trait]
pub trait FillerBank: Send + Sync + 'static {
    /// The filler `pcm` (mono f32 at the input rate) sounds like — `None`
    /// when nothing is close enough.
    async fn matches(&self, pcm: &[f32]) -> anyhow::Result<Option<FillerMatch>>;
    /// The fillers, as `(id, words)`: what system 1 picks from.
    async fn phrases(&self) -> anyhow::Result<Vec<(u64, String)>>;
    /// System 1 ruled a sound the bank missed (`pcm`, transcribed `text`) a
    /// filler: `phrase` (its id) learns it, or a new filler is made of it.
    async fn learn(&self, pcm: &[f32], text: &str, phrase: Option<u64>) -> anyhow::Result<()>;
    /// A match (`pcm`), its words transcribed: `true` when they are a filler
    /// the bank knows (it learns the sound); `false` when they are real speech
    /// (the bank keeps it out from now on).
    async fn confirm(&self, matched: &FillerMatch, pcm: &[f32], said: &str) -> anyhow::Result<bool>;
    /// The longest filler kept (voiced ms, see [`crate::audio::wave::voiced_ms`]):
    /// a longer sound is no filler. `None`: not known.
    fn longest_ms(&self) -> Option<u32> {
        None
    }
}

/// Whether two transcripts are the same filler, spelling aside ("ok" /
/// "Okay.", "mhm" / "Mm-hmm", "thik hai" / "Theek hai").
pub fn same_words(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<Vec<char>>();
    let (a, b) = (norm(a), norm(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (short, long) = (a.len().min(b.len()), a.len().max(b.len()));
    // One a clipped form of the other ("ok" / "okay"), or ≥ 60 % alike.
    a == b || (short >= 2 && 2 * short >= long && (a.starts_with(&b) || b.starts_with(&a))) || 5 * edits(&a, &b) <= 2 * long
}

/// Levenshtein distance.
fn edits(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + (ca != cb) as usize).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_filler_spelled_differently() {
        for (a, b) in [("ok", "Okay."), ("mhm", "Mm-hmm."), ("thik hai", "Theek hai."), ("uh huh", "Uh-huh."), ("Okay.", "okay")] {
            assert!(same_words(a, b), "{a} ~ {b}");
        }
        for (a, b) in [("yes", "Yeah."), ("what time is it", "Okay."), ("go on", "Got it."), ("go", "Got it."), ("", "Okay.")] {
            assert!(!same_words(a, b), "{a} !~ {b}");
        }
    }
}
