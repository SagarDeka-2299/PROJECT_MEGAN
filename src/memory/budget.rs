//! # `memory::budget` — token counting + budget fitting
//!
//! Context assembly is token-budgeted so the composed prompt fits the model's
//! window. Counting is **pluggable**: the default is a cheap heuristic (good
//! enough to avoid overflow with a safety margin); a precise tokenizer-backed
//! counter (e.g. Gemma's own tokenizer, which the local LLM crate already loads)
//! can be supplied by implementing [`TokenCounter`].

/// Estimates the token count of a string.
pub trait TokenCounter: Send + Sync {
    fn count(&self, text: &str) -> usize;
}

/// Cheap, dependency-free estimate: ~1 token per 4 characters (the common
/// English rule of thumb), rounded up. Deliberately a slight over-estimate so
/// budgeting errs toward leaving headroom.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeuristicCounter;

impl TokenCounter for HeuristicCounter {
    fn count(&self, text: &str) -> usize {
        let chars = text.chars().count();
        chars.div_ceil(4)
    }
}

/// Truncate `text` so its estimated token count is `<= max_tokens`, cutting at a
/// char boundary near the end. Returns the (possibly unchanged) text. Trimming
/// happens from the **front** when `keep_tail` is true (keep most-recent), else
/// from the back.
pub fn fit_text(text: &str, max_tokens: usize, counter: &dyn TokenCounter, keep_tail: bool) -> String {
    if counter.count(text) <= max_tokens {
        return text.to_string();
    }
    // Binary-search the largest char-prefix/suffix that fits.
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut lo = 0usize;
    let mut hi = n;
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let slice: String = if keep_tail {
            chars[n - mid..].iter().collect()
        } else {
            chars[..mid].iter().collect()
        };
        if counter.count(&slice) <= max_tokens {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let kept: String = if keep_tail {
        chars[n - lo..].iter().collect()
    } else {
        chars[..lo].iter().collect()
    };
    if keep_tail {
        format!("…{kept}")
    } else {
        format!("{kept}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heuristic_counts_roughly_quarter_chars() {
        let c = HeuristicCounter;
        assert_eq!(c.count(""), 0);
        assert_eq!(c.count("abcd"), 1);
        assert_eq!(c.count("abcde"), 2); // 5 chars → ceil(5/4)=2
    }

    #[test]
    fn fit_text_leaves_short_text_untouched() {
        let c = HeuristicCounter;
        let s = "short";
        assert_eq!(fit_text(s, 100, &c, false), s);
    }

    #[test]
    fn fit_text_trims_to_budget() {
        let c = HeuristicCounter;
        let long = "x".repeat(400); // ~100 tokens
        let out = fit_text(&long, 10, &c, false);
        assert!(c.count(&out) <= 10 + 1); // +1 for the ellipsis char's negligible cost
        assert!(out.ends_with('…'));
    }

    #[test]
    fn fit_text_keep_tail_retains_end() {
        let c = HeuristicCounter;
        let s = format!("{}END", "x".repeat(400));
        let out = fit_text(&s, 5, &c, true);
        assert!(out.starts_with('…'));
        assert!(out.contains("END"));
    }
}
