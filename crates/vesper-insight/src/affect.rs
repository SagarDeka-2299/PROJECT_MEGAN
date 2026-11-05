//! How the user felt, utterance by utterance. **System 1** rates each user
//! line in the context of the conversation (sentiment −1..1, one emotion
//! from [`EMOTIONS`], intensity 0..1). Without a model, or for lines it did
//! not rate, a small lexicon gives a rougher reading, so the analytics always
//! have a value; `source` says which one it was.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vesper_link::history::{CallRecord, Speaker};

use crate::brain::{ask_json, Brains};

/// The emotions an utterance is read as.
pub const EMOTIONS: &[&str] = &["neutral", "joy", "gratitude", "interest", "surprise", "confusion", "frustration", "anger", "sadness", "fear", "impatience"];

/// Negative emotions (for alerts and the reflection's attention).
pub const NEGATIVE: &[&str] = &["confusion", "frustration", "anger", "sadness", "fear", "impatience"];

/// One rated user utterance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnAffect {
    /// Its place in the transcript.
    pub index: u32,
    pub text: String,
    /// When it was said, ms from the call's start.
    pub at_ms: Option<u64>,
    /// −1 (very negative) .. 1 (very positive).
    pub sentiment: f64,
    pub emotion: String,
    /// 0..1.
    pub intensity: f64,
    /// `system1` or `lexicon`.
    pub source: String,
}

/// The call's mood as a whole.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AffectSummary {
    pub average: Option<f64>,
    /// The first and last utterances' (each the mean of up to two).
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub dominant_emotion: Option<String>,
    pub emotions: BTreeMap<String, u32>,
    /// `system1`, `lexicon` or `mixed`.
    pub source: String,
}

/// Lines rated per System 1 request.
const BATCH: usize = 40;
/// Conversation lines shown before a batch for context.
const CONTEXT_LINES: usize = 6;

/// The user's lines of `record`: (index in the transcript, text, when).
fn user_lines(record: &CallRecord) -> Vec<(u32, String, Option<u64>)> {
    record.transcript.iter().enumerate().filter(|(_, e)| matches!(e.speaker, Speaker::User) && !e.text.trim().is_empty()).map(|(i, e)| (i as u32, e.text.trim().to_string(), e.from_ms)).collect()
}

const RATE_SYSTEM: &str = "You rate how a caller feels in a voice call with an AI assistant named VESPER. \
For every numbered caller line give: sentiment from -1 (very negative) to 1 (very positive); the one emotion that fits best, \
from this list only: neutral, joy, gratitude, interest, surprise, confusion, frustration, anger, sadness, fear, impatience; \
and its intensity from 0 to 1. Judge each line in the light of the conversation around it (\"sure\" after a long wait is not joy). \
Transcripts may contain sound cues like (laughs) or (sighs): use them. \
Answer with JSON only: {\"ratings\":[{\"i\":1,\"s\":0.2,\"e\":\"interest\",\"x\":0.4}]}, one entry per numbered line.";

/// Rate every user line of `record`: System 1 where it answers, the lexicon
/// for the rest.
pub async fn rate(record: &CallRecord, brains: &Brains) -> Vec<TurnAffect> {
    let lines = user_lines(record);
    let mut out: BTreeMap<u32, TurnAffect> = BTreeMap::new();
    if let Some(brain) = brains.fast() {
        for batch in lines.chunks(BATCH) {
            let prompt = batch_prompt(record, batch);
            match ask_json(brain.as_ref(), RATE_SYSTEM, &prompt).await {
                Ok(v) => {
                    for (n, rating) in parse_ratings(&v) {
                        // `n` counts from 1 within the batch.
                        let Some((index, text, at)) = n.checked_sub(1).and_then(|k| batch.get(k)) else { continue };
                        out.insert(*index, TurnAffect { index: *index, text: text.clone(), at_ms: *at, sentiment: rating.0, emotion: rating.1, intensity: rating.2, source: "system1".into() });
                    }
                }
                Err(e) => tracing::warn!(target: "insight", "System 1 could not rate the user's mood (the lexicon does): {e:#}"),
            }
        }
    }
    for (index, text, at) in lines {
        out.entry(index).or_insert_with(|| {
            let (sentiment, emotion, intensity) = lexicon(&text);
            TurnAffect { index, text, at_ms: at, sentiment, emotion: emotion.into(), intensity, source: "lexicon".into() }
        });
    }
    out.into_values().collect()
}

/// The conversation up to and including `batch`, its lines numbered from 1.
fn batch_prompt(record: &CallRecord, batch: &[(u32, String, Option<u64>)]) -> String {
    let first = batch.first().map(|b| b.0 as usize).unwrap_or(0);
    let last = batch.last().map(|b| b.0 as usize).unwrap_or(0);
    let numbered: BTreeMap<usize, usize> = batch.iter().enumerate().map(|(n, b)| (b.0 as usize, n + 1)).collect();
    let mut out = String::from("Conversation:\n");
    for (i, e) in record.transcript.iter().enumerate().skip(first.saturating_sub(CONTEXT_LINES)).take(last + 1 - first.saturating_sub(CONTEXT_LINES)) {
        let text: String = e.text.chars().take(600).collect();
        match (&e.speaker, numbered.get(&i)) {
            (Speaker::User, Some(n)) => out.push_str(&format!("[{n}] CALLER: {text}\n")),
            (Speaker::User, None) => out.push_str(&format!("CALLER: {text}\n")),
            (Speaker::Assistant, _) if e.filler => out.push_str(&format!("VESPER (backchannel): {text}\n")),
            (Speaker::Assistant, _) => out.push_str(&format!("VESPER{}: {text}\n", if e.interrupted { " (cut off by the caller)" } else { "" })),
            (Speaker::Agent, _) => {}
        }
    }
    out.push_str(&format!("\nRate the {} numbered CALLER lines.", batch.len()));
    out
}

/// `(n, (sentiment, emotion, intensity))` from System 1's answer.
fn parse_ratings(v: &serde_json::Value) -> Vec<(usize, (f64, String, f64))> {
    let list = v.get("ratings").or_else(|| v.get("lines")).unwrap_or(v);
    let Some(items) = list.as_array() else { return Vec::new() };
    items
        .iter()
        .enumerate()
        .filter_map(|(k, r)| {
            let n = r.get("i").or_else(|| r.get("index")).and_then(|i| i.as_u64()).map(|i| i as usize).unwrap_or(k + 1);
            let s = r.get("s").or_else(|| r.get("sentiment")).and_then(|s| s.as_f64())?;
            let e = r.get("e").or_else(|| r.get("emotion")).and_then(|e| e.as_str()).map(|e| e.trim().to_lowercase()).unwrap_or_default();
            let x = r.get("x").or_else(|| r.get("intensity")).and_then(|x| x.as_f64()).unwrap_or(s.abs());
            let emotion = if EMOTIONS.contains(&e.as_str()) { e } else { "neutral".to_string() };
            Some((n, (s.clamp(-1.0, 1.0), emotion, x.clamp(0.0, 1.0))))
        })
        .collect()
}

/// The call's mood from its rated lines.
pub fn summarize(turns: &[TurnAffect]) -> AffectSummary {
    if turns.is_empty() {
        return AffectSummary::default();
    }
    let s: Vec<f64> = turns.iter().map(|t| t.sentiment).collect();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let edge = 2.min(s.len());
    let mut emotions: BTreeMap<String, u32> = BTreeMap::new();
    for t in turns {
        *emotions.entry(t.emotion.clone()).or_default() += 1;
    }
    // The strongest feeling that is not plain neutral wins when it appears at all.
    // Ties go to the first in the list's (alphabetical) order, so it never flickers.
    let most = |it: &mut dyn Iterator<Item = (&String, &u32)>| it.min_by_key(|(_, n)| std::cmp::Reverse(**n)).map(|(e, _)| e.clone());
    let dominant = most(&mut emotions.iter().filter(|(e, _)| e.as_str() != "neutral")).or_else(|| most(&mut emotions.iter()));
    let sources: std::collections::BTreeSet<&str> = turns.iter().map(|t| t.source.as_str()).collect();
    AffectSummary {
        average: Some(round(mean(&s))),
        start: Some(round(mean(&s[..edge]))),
        end: Some(round(mean(&s[s.len() - edge..]))),
        min: s.iter().cloned().reduce(f64::min).map(round),
        max: s.iter().cloned().reduce(f64::max).map(round),
        dominant_emotion: dominant,
        emotions,
        source: if sources.len() == 1 { sources.into_iter().next().unwrap_or_default().to_string() } else { "mixed".into() },
    }
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

// ── The lexicon ──────────────────────────────────────────────────────────

const POSITIVE: &[(&str, f64)] = &[
    ("good", 1.0), ("great", 1.5), ("awesome", 2.0), ("amazing", 2.0), ("perfect", 2.0), ("love", 2.0), ("like", 0.5), ("nice", 1.0), ("thanks", 1.5), ("thank", 1.5),
    ("helpful", 1.5), ("excellent", 2.0), ("wonderful", 2.0), ("fantastic", 2.0), ("happy", 1.5), ("glad", 1.5), ("cool", 1.0), ("appreciate", 1.5), ("brilliant", 2.0),
    ("beautiful", 1.5), ("best", 1.5), ("exactly", 1.0), ("correct", 0.8), ("yes", 0.3), ("yeah", 0.3), ("sure", 0.3), ("okay", 0.2), ("fine", 0.3), ("works", 0.8),
    ("solved", 1.5), ("fixed", 1.2), ("haan", 0.3), ("theek", 0.5), ("accha", 0.6), ("badhiya", 1.5), ("shukriya", 1.5), ("dhanyavad", 1.5), ("wow", 1.0), ("yay", 1.5),
];

const NEGATIVE_WORDS: &[(&str, f64)] = &[
    ("bad", 1.2), ("terrible", 2.0), ("awful", 2.0), ("horrible", 2.0), ("hate", 2.0), ("worst", 2.0), ("wrong", 1.2), ("problem", 0.8), ("issue", 0.6), ("broken", 1.5),
    ("angry", 2.0), ("annoying", 1.5), ("annoyed", 1.5), ("frustrated", 1.8), ("frustrating", 1.8), ("ridiculous", 1.8), ("useless", 2.0), ("stupid", 2.0), ("slow", 1.0),
    ("disappointed", 1.8), ("upset", 1.6), ("sad", 1.5), ("unfortunately", 1.0), ("confused", 1.0), ("confusing", 1.0), ("worried", 1.2), ("afraid", 1.2), ("scared", 1.4),
    ("late", 0.8), ("waiting", 0.6), ("cancel", 0.8), ("refund", 0.6), ("complaint", 1.2), ("unacceptable", 2.0), ("fail", 1.2), ("failed", 1.2), ("error", 1.0),
    ("ugh", 1.5), ("damn", 1.5), ("bakwas", 2.0), ("pareshan", 1.5), ("nonsense", 1.6), ("rude", 1.8),
];

const NEGATORS: &[&str] = &["not", "no", "never", "don't", "dont", "doesn't", "doesnt", "didn't", "didnt", "isn't", "isnt", "wasn't", "wasnt", "can't", "cant", "cannot", "won't", "wont", "nahi", "nothing"];
const INTENSIFIERS: &[&str] = &["very", "really", "so", "extremely", "totally", "absolutely", "super", "bahut"];

const EMOTION_CUES: &[(&str, &[&str])] = &[
    ("gratitude", &["thank", "thanks", "appreciate", "grateful", "shukriya", "dhanyavad"]),
    ("anger", &["angry", "furious", "hate", "worst", "unacceptable", "stupid", "shut up", "damn", "rude", "bakwas"]),
    ("frustration", &["frustrat", "annoy", "ugh", "ridiculous", "useless", "still not", "already told", "keeps", "again?", "pareshan", "nonsense"]),
    ("impatience", &["hurry", "quick", "faster", "come on", "how long", "just tell me", "get to the point", "waiting", "jaldi"]),
    ("confusion", &["confus", "don't understand", "dont understand", "what do you mean", "not sure", "huh", "unclear", "pardon", "lost me", "samajh nahi"]),
    ("fear", &["worried", "afraid", "scared", "anxious", "nervous", "panic", "dar"]),
    ("sadness", &["sad", "unfortunately", "disappointed", "upset", "miss ", "lost", "crying", "(sighs)"]),
    ("surprise", &["wow", "really?", "seriously", "no way", "whoa", "oh!"]),
    ("joy", &["great", "awesome", "amazing", "love", "perfect", "wonderful", "fantastic", "happy", "glad", "excellent", "yay", "(laughs)", "(laughter)", "badhiya"]),
    ("interest", &["tell me", "how does", "what about", "curious", "interesting", "explain", "how do", "can you", "could you"]),
];

/// A rough reading of `text` without a model: (sentiment, emotion, intensity).
pub fn lexicon(text: &str) -> (f64, &'static str, f64) {
    let lower = text.to_lowercase();
    let tokens: Vec<String> = lower.split(|c: char| c.is_whitespace() || ",.;:!?\"()".contains(c)).filter(|t| !t.is_empty()).map(str::to_string).collect();
    let mut sum = 0.0;
    let mut flip_left = 0usize;
    let mut boost = 1.0;
    for t in &tokens {
        if NEGATORS.contains(&t.as_str()) {
            flip_left = 3;
            continue;
        }
        if INTENSIFIERS.contains(&t.as_str()) {
            boost = 1.5;
            continue;
        }
        let score = POSITIVE.iter().find(|(w, _)| w == t).map(|(_, s)| *s).or_else(|| NEGATIVE_WORDS.iter().find(|(w, _)| w == t).map(|(_, s)| -*s));
        if let Some(mut s) = score {
            s *= boost;
            if flip_left > 0 {
                s = -s * 0.8;
            }
            sum += s;
        }
        flip_left = flip_left.saturating_sub(1);
        boost = 1.0;
    }
    let sentiment = (sum / 2.0).tanh();
    let emotion = EMOTION_CUES.iter().find(|(_, cues)| cues.iter().any(|c| lower.contains(c))).map(|(e, _)| *e);
    let emotion = match emotion {
        // "not great" is no joy.
        Some("joy") | Some("gratitude") if sentiment < -0.2 => "frustration",
        Some(e) => e,
        None if sentiment > 0.35 => "joy",
        None if sentiment < -0.35 => "frustration",
        None => "neutral",
    };
    let intensity = (sentiment.abs() * 0.8 + if lower.contains('!') { 0.2 } else { 0.0 }).min(1.0);
    (round(sentiment), emotion, round(intensity))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lexicon_reads_plain_moods() {
        let (s, e, _) = lexicon("Thank you so much, that was really helpful!");
        assert!(s > 0.5 && e == "gratitude", "{s} {e}");
        let (s, e, _) = lexicon("This is ridiculous, it is still not working.");
        assert!(s < -0.3 && e == "frustration", "{s} {e}");
        let (s, _, _) = lexicon("That is not good at all");
        assert!(s < 0.0, "negation flips: {s}");
        let (s, e, _) = lexicon("What time does the shop open?");
        assert!(s.abs() < 0.2 && e == "neutral", "{s} {e}");
        let (_, e, _) = lexicon("Sorry, I don't understand what you mean");
        assert_eq!(e, "confusion");
    }

    #[test]
    fn ratings_parse_leniently() {
        let v = serde_json::json!({ "ratings": [{ "i": 2, "s": -0.7, "e": "Anger", "x": 0.9 }, { "index": 1, "sentiment": 3.0, "emotion": "bliss" }] });
        let got = parse_ratings(&v);
        assert_eq!(got[0], (2, (-0.7, "anger".into(), 0.9)));
        assert_eq!(got[1].0, 1);
        assert_eq!(got[1].1 .0, 1.0, "clamped");
        assert_eq!(got[1].1 .1, "neutral", "unknown emotions are neutral");
    }

    #[test]
    fn a_summary_finds_start_end_and_the_dominant_feeling() {
        let t = |s: f64, e: &str| TurnAffect { index: 0, text: String::new(), at_ms: None, sentiment: s, emotion: e.into(), intensity: 0.5, source: "lexicon".into() };
        let sum = summarize(&[t(-0.8, "frustration"), t(-0.4, "frustration"), t(0.0, "neutral"), t(0.6, "gratitude"), t(0.8, "gratitude"), t(0.2, "neutral"), t(0.1, "neutral")]);
        assert_eq!(sum.start, Some(-0.6));
        assert_eq!(sum.end, Some(0.15));
        assert_eq!(sum.min, Some(-0.8));
        assert_eq!(sum.dominant_emotion.as_deref(), Some("frustration"), "a tie among feelings goes to the first; neutral only wins alone");
        assert_eq!(summarize(&[]).average, None);
    }
}
