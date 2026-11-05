//! What a call was about and how it ended, as **System 2** reads it: a
//! summary, the caller's intent, the outcome, a judged quality, the topics,
//! and the moments that went wrong (each pointing at its line). Issues the
//! numbers show by themselves (slow answers, many cut-offs, failures) are
//! added whether or not a model answered.

use serde::{Deserialize, Serialize};
use vesper_link::history::{CallRecord, Speaker};

use crate::affect::{AffectSummary, TurnAffect};
use crate::brain::{ask_json, Brain};
use crate::metrics::CallMetrics;

/// Kinds of issue an analysis names.
pub const ISSUE_KINDS: &[&str] = &["latency", "misunderstanding", "interruption", "wrong_answer", "tone", "verbosity", "repetition", "turn_taking", "audio", "flow", "reliability", "other"];

/// How a call can end.
pub const OUTCOMES: &[&str] = &["resolved", "partially_resolved", "unresolved", "abandoned", "informational", "unknown"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub kind: String,
    /// The transcript line it happened at (from 0), when there is one.
    pub turn: Option<u32>,
    pub detail: String,
    /// `model` or `metrics`.
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CallAnalysis {
    pub summary: String,
    pub user_intent: String,
    pub outcome: String,
    pub resolved: Option<bool>,
    /// 0..100, as the model judged it.
    pub quality: Option<f64>,
    /// Estimated satisfaction, 1..5.
    pub csat: Option<f64>,
    pub topics: Vec<String>,
    pub issues: Vec<Issue>,
    pub highlights: Vec<String>,
    /// e.g. "curious → frustrated → relieved".
    pub emotion_arc: String,
    pub follow_ups: Vec<String>,
    /// Which brain wrote it (`none`: numbers only).
    pub model: String,
}

/// The longest transcript put in a prompt (head and tail kept beyond it).
const MAX_TRANSCRIPT_CHARS: usize = 14_000;

/// `record`'s transcript for a prompt: numbered lines, marked where the
/// caller cut VESPER off, spoke over it, or VESPER backchannelled.
pub fn transcript_text(record: &CallRecord, affect: &[TurnAffect]) -> String {
    let mood: std::collections::HashMap<u32, &TurnAffect> = affect.iter().map(|a| (a.index, a)).collect();
    let lines: Vec<String> = record
        .transcript
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let who = match e.speaker {
                Speaker::User if e.aside => "CALLER (over VESPER)",
                Speaker::User => "CALLER",
                Speaker::Assistant if e.filler => "VESPER (backchannel)",
                Speaker::Assistant => "VESPER",
                Speaker::Agent => "AGENT",
            };
            let cut = if e.interrupted { " [cut off by the caller]" } else { "" };
            let at = e.from_ms.map(|t| format!(" @{:.1}s", t as f64 / 1000.0)).unwrap_or_default();
            let feel = mood.get(&(i as u32)).map(|a| format!(" {{mood {:+.1} {}}}", a.sentiment, a.emotion)).unwrap_or_default();
            format!("{i}{at} {who}: {}{cut}{feel}", e.text.trim())
        })
        .collect();
    let all = lines.join("\n");
    if all.len() <= MAX_TRANSCRIPT_CHARS {
        return all;
    }
    // Keep the start and the end: how it began and how it was left.
    let mut head = String::new();
    let mut tail: Vec<&String> = Vec::new();
    let half = MAX_TRANSCRIPT_CHARS / 2;
    for l in &lines {
        if head.len() + l.len() > half {
            break;
        }
        head.push_str(l);
        head.push('\n');
    }
    let mut size = 0;
    for l in lines.iter().rev() {
        if size + l.len() > half {
            break;
        }
        size += l.len();
        tail.push(l);
    }
    tail.reverse();
    format!("{head}… ({} lines left out) …\n{}", lines.len().saturating_sub(head.lines().count() + tail.len()), tail.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n"))
}

/// The numbers a model should see beside the transcript.
pub fn metrics_text(m: &CallMetrics, mood: &AffectSummary) -> String {
    let secs = |v: Option<f64>| v.map(|v| format!("{:.1} s", v / 1000.0)).unwrap_or_else(|| "n/a".into());
    format!(
        "Call: {} via {}{}; {:.0} s; {} caller turns, {} replies; median answer delay {}, slowest (p95) {}; {} replies cut off, {} remarks over VESPER, {} backchannels; {} errors, {} provider failovers{}; caller mood {} (start {}, end {}).",
        m.call_id,
        m.channel,
        if m.direction.is_empty() { String::new() } else { format!(" ({})", m.direction) },
        m.duration_ms as f64 / 1000.0,
        m.user_turns,
        m.agent_turns,
        secs(m.response_ms_p50),
        secs(m.response_ms_p95),
        m.interruptions,
        m.asides,
        m.fillers,
        m.errors,
        m.failovers,
        match (&m.flow, m.goal_reached) {
            (Some(f), Some(true)) => format!("; flow `{f}` reached its goal"),
            (Some(f), Some(false)) => format!("; flow `{f}` ended without its goal"),
            (Some(f), None) => format!("; flow `{f}`"),
            _ => String::new(),
        },
        mood.average.map(|a| format!("{a:+.2}")).unwrap_or_else(|| "unknown".into()),
        mood.start.map(|a| format!("{a:+.2}")).unwrap_or_else(|| "?".into()),
        mood.end.map(|a| format!("{a:+.2}")).unwrap_or_else(|| "?".into()),
    )
}

const ANALYSIS_SYSTEM: &str = "You review recorded calls between a caller and VESPER, a real-time AI voice assistant. \
Read the transcript and the measurements and report what happened, fairly and specifically. Line numbers refer to the transcript. \
Answer with JSON only, exactly these keys:\n\
{\"summary\": \"2-3 sentences\", \"user_intent\": \"what the caller wanted\", \
\"outcome\": \"resolved|partially_resolved|unresolved|abandoned|informational|unknown\", \"resolved\": true, \
\"quality\": 0-100, \"csat\": 1-5, \"topics\": [\"short topic\"], \
\"issues\": [{\"kind\": \"latency|misunderstanding|interruption|wrong_answer|tone|verbosity|repetition|turn_taking|audio|flow|reliability|other\", \"turn\": 3, \"detail\": \"what went wrong\"}], \
\"highlights\": [\"what went well\"], \"emotion_arc\": \"e.g. curious -> frustrated -> relieved\", \"follow_ups\": [\"anything left to do for the caller\"]}";

/// Analyse a call with `brain` (System 2); numbers only without one, or when it fails.
pub async fn analyze(record: &CallRecord, metrics: &CallMetrics, affect: &[TurnAffect], mood: &AffectSummary, brain: Option<&dyn Brain>) -> CallAnalysis {
    let mut analysis = match brain {
        Some(b) if !record.transcript.is_empty() => {
            let prompt = format!("Measurements: {}\n\nTranscript:\n{}", metrics_text(metrics, mood), transcript_text(record, affect));
            match ask_json(b, ANALYSIS_SYSTEM, &prompt).await {
                Ok(v) => parse(&v, &b.name()),
                Err(e) => {
                    tracing::warn!(target: "insight", call = %metrics.call_id, "the call analysis failed (numbers only): {e:#}");
                    plain(record)
                }
            }
        }
        _ => plain(record),
    };
    analysis.issues.extend(measured_issues(metrics));
    analysis
}

/// What can be said without a model.
fn plain(record: &CallRecord) -> CallAnalysis {
    let first = record.transcript.iter().find(|e| matches!(e.speaker, Speaker::User)).map(|e| e.text.chars().take(160).collect::<String>());
    CallAnalysis {
        summary: match &first {
            Some(f) => format!("The caller opened with: \u{201c}{f}\u{201d}"),
            None => "Nobody spoke.".into(),
        },
        outcome: if first.is_none() { "abandoned".into() } else { "unknown".into() },
        model: "none".into(),
        ..Default::default()
    }
}

fn strings(v: &serde_json::Value, key: &str, max: usize) -> Vec<String> {
    v.get(key).and_then(|a| a.as_array()).into_iter().flatten().filter_map(|s| s.as_str()).map(|s| s.trim().chars().take(200).collect::<String>()).filter(|s| !s.is_empty()).take(max).collect()
}

fn text(v: &serde_json::Value, key: &str, max: usize) -> String {
    v.get(key).and_then(|s| s.as_str()).unwrap_or_default().trim().chars().take(max).collect()
}

/// The model's answer, checked: unknown kinds and outcomes become `other` /
/// `unknown`, numbers are clamped.
fn parse(v: &serde_json::Value, model: &str) -> CallAnalysis {
    let outcome = text(v, "outcome", 40).to_lowercase().replace([' ', '-'], "_");
    let issues = v
        .get("issues")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .take(12)
        .filter_map(|i| {
            let detail = text(i, "detail", 300);
            if detail.is_empty() {
                return None;
            }
            let kind = text(i, "kind", 40).to_lowercase().replace([' ', '-'], "_");
            Some(Issue { kind: if ISSUE_KINDS.contains(&kind.as_str()) { kind } else { "other".into() }, turn: i.get("turn").and_then(|t| t.as_u64()).map(|t| t as u32), detail, source: "model".into() })
        })
        .collect();
    CallAnalysis {
        summary: text(v, "summary", 800),
        user_intent: text(v, "user_intent", 300),
        outcome: if OUTCOMES.contains(&outcome.as_str()) { outcome } else { "unknown".into() },
        resolved: v.get("resolved").and_then(|r| r.as_bool()),
        quality: v.get("quality").and_then(|q| q.as_f64()).map(|q| q.clamp(0.0, 100.0)),
        csat: v.get("csat").and_then(|q| q.as_f64()).map(|q| q.clamp(1.0, 5.0)),
        topics: strings(v, "topics", 8).into_iter().map(|t| t.to_lowercase()).collect(),
        issues,
        highlights: strings(v, "highlights", 6),
        emotion_arc: text(v, "emotion_arc", 160),
        follow_ups: strings(v, "follow_ups", 6),
        model: model.to_string(),
    }
}

/// Issues the numbers show by themselves.
pub fn measured_issues(m: &CallMetrics) -> Vec<Issue> {
    let mut out = Vec::new();
    let issue = |kind: &str, detail: String| Issue { kind: kind.into(), turn: None, detail, source: "metrics".into() };
    if let Some(p50) = m.response_ms_p50.filter(|p| *p > 2_500.0) {
        out.push(issue("latency", format!("slow answers: the caller waited {:.1} s at the median", p50 / 1000.0)));
    }
    if m.agent_turns >= 3 && m.interruption_rate() > 0.3 {
        out.push(issue("interruption", format!("{} of {} replies were cut off: replies may be too long or too slow to start", m.interruptions, m.agent_turns)));
    }
    if m.errors + m.failovers + m.stage_restarts > 0 {
        out.push(issue("reliability", format!("{} errors, {} provider failovers, {} stage restarts", m.errors, m.failovers, m.stage_restarts)));
    }
    if m.goal_reached == Some(false) {
        out.push(issue("flow", "the call flow ended without reaching its goal".into()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_answer_is_checked() {
        let v = serde_json::json!({
            "summary": "Asked about opening hours.", "user_intent": "know when the shop opens", "outcome": "Resolved", "resolved": true,
            "quality": 140, "csat": 0, "topics": ["Opening Hours"], "issues": [{ "kind": "slow", "turn": 2, "detail": "a long pause" }, { "kind": "tone", "detail": "" }],
            "highlights": ["clear answer"], "emotion_arc": "neutral -> pleased", "follow_ups": []
        });
        let a = parse(&v, "m");
        assert_eq!(a.outcome, "resolved");
        assert_eq!((a.quality, a.csat), (Some(100.0), Some(1.0)));
        assert_eq!(a.topics, ["opening hours"]);
        assert_eq!(a.issues.len(), 1, "an issue without detail is dropped");
        assert_eq!(a.issues[0].kind, "other");
        assert_eq!(a.issues[0].turn, Some(2));
    }

    #[test]
    fn numbers_alone_raise_issues() {
        let m = CallMetrics { response_ms_p50: Some(3_000.0), agent_turns: 4, interruptions: 2, errors: 1, goal_reached: Some(false), ..Default::default() };
        let kinds: Vec<String> = measured_issues(&m).into_iter().map(|i| i.kind).collect();
        assert_eq!(kinds, ["latency", "interruption", "reliability", "flow"]);
        assert!(measured_issues(&CallMetrics::default()).is_empty());
    }
}
