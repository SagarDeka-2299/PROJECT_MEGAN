//! # `context::recall` — out-of-context history
//!
//! Turns folded into the rolling summary are not lost: they move here verbatim
//! and are searched on every compose, so a detail the summary dropped can still
//! resurface when the user brings it up again.

/// Verbatim store of compacted turns with keyword retrieval.
#[derive(Debug, Default)]
pub struct Recall {
    turns: Vec<String>,
}

impl Recall {
    pub fn put(&mut self, turn: String) {
        self.turns.push(turn);
    }

    /// Up to `k` stored turns sharing the most distinct keywords (≥ 4 chars)
    /// with `query`, most relevant first; ties prefer newer turns.
    pub fn search(&self, query: &str, k: usize) -> Vec<&str> {
        let keys = keywords(query);
        if keys.is_empty() || k == 0 {
            return Vec::new();
        }
        let mut scored: Vec<(usize, usize)> = self
            .turns
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let words = keywords(t);
                (keys.iter().filter(|w| words.binary_search(w).is_ok()).count(), i)
            })
            .filter(|(score, _)| *score > 0)
            .collect();
        scored.sort_by(|a, b| b.cmp(a));
        scored.into_iter().take(k).map(|(_, i)| self.turns[i].as_str()).collect()
    }
}

/// Sorted, de-duplicated lowercase words of at least 4 characters.
fn keywords(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(str::to_lowercase)
        .collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_turns_by_shared_keywords_newest_first_on_ties() {
        let mut r = Recall::default();
        r.put("user: my sister Priya lives in Pune".into());
        r.put("assistant: noted, the weather is nice".into());
        r.put("user: Priya just moved to Delhi".into());
        let hits = r.search("where does Priya live now?", 5);
        assert_eq!(hits.len(), 2);
        assert!(hits[0].contains("Delhi"), "newer tie should rank first: {hits:?}");
        assert!(r.search("the", 5).is_empty());
    }
}
