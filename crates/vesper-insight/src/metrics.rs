//! What a call measurably was — no model involved: who spoke how much, how
//! fast VESPER answered, how often it was cut off, what failed, what it cost.
//! Every number here comes from the call's record and its traced events, so
//! it is the same every time it is computed.

use serde::{Deserialize, Serialize};
use vesper_link::history::{CallRecord, Speaker};

/// Provider usage of one call, summed over its tasks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub audio_ms: u64,
}

/// Everything known about a finished call.
#[derive(Debug, Clone)]
pub struct CallInputs {
    pub record: CallRecord,
    /// The call's session events as the trace store keeps them:
    /// `{"seq", "t_ms", "event": {"type", "data"}}` (may be empty).
    pub events: Vec<serde_json::Value>,
    pub usage: Usage,
    /// How the audio travelled: `browser`, `webrtc`, `phone`, `local`.
    pub channel: String,
    /// `inbound` / `outbound` for phone calls, else empty.
    pub direction: String,
    /// The other party, when there is one to name (a phone number).
    pub peer: Option<String>,
}

/// Spoken words per second, to estimate talk time where the transcript has no times.
const WORDS_PER_SECOND: f64 = 2.5;

/// What a call measurably was.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CallMetrics {
    pub call_id: String,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub duration_ms: i64,
    pub channel: String,
    pub direction: String,
    pub peer: Option<String>,
    /// The call flow it followed, by name.
    pub flow: Option<String>,
    pub user_turns: u32,
    pub agent_turns: u32,
    pub user_words: u32,
    pub agent_words: u32,
    pub user_talk_ms: i64,
    pub agent_talk_ms: i64,
    /// The user's share of all talk time (0..1); `None` when nobody spoke.
    pub talk_ratio: Option<f64>,
    /// Replies the user cut off.
    pub interruptions: u32,
    /// Things the user said over a reply that went on.
    pub asides: u32,
    /// Backchannels, nudges and repairs VESPER said.
    pub fillers: u32,
    /// Inserts and interrupts from external agents.
    pub agent_events: u32,
    /// User stopped → first reply audio, per answered turn.
    pub response_ms: Vec<u64>,
    pub response_ms_avg: Option<f64>,
    pub response_ms_p50: Option<f64>,
    pub response_ms_p95: Option<f64>,
    pub first_response_ms: Option<f64>,
    pub errors: u32,
    pub warnings: u32,
    pub failovers: u32,
    pub stage_restarts: u32,
    pub judge_failures: u32,
    /// The longest quiet between two lines of the transcript.
    pub longest_silence_ms: Option<i64>,
    /// Whether a call flow reached its goal (`None`: no flow, or it never ended).
    pub goal_reached: Option<bool>,
    pub usage: Usage,
}

fn words(text: &str) -> u32 {
    text.split_whitespace().count() as u32
}

/// The `p`-th percentile (0..1) of sorted `v`.
pub fn percentile(sorted: &[u64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (sorted.len() - 1) as f64 * p.clamp(0.0, 1.0);
    let (lo, hi) = (rank.floor() as usize, rank.ceil() as usize);
    let frac = rank - lo as f64;
    Some(sorted[lo] as f64 * (1.0 - frac) + sorted[hi] as f64 * frac)
}

impl CallMetrics {
    pub fn compute(inputs: &CallInputs) -> Self {
        let r = &inputs.record;
        let started = r.started_at.timestamp_millis();
        let ended = r.ended_at.map(|e| e.timestamp_millis()).unwrap_or(started).max(started);
        let mut m = CallMetrics {
            call_id: r.id.to_string(),
            started_at_ms: started,
            ended_at_ms: ended,
            duration_ms: ended - started,
            channel: inputs.channel.clone(),
            direction: inputs.direction.clone(),
            peer: inputs.peer.clone(),
            flow: r.flow.as_ref().and_then(|f| f.get("name")).and_then(|n| n.as_str()).map(str::to_string),
            usage: inputs.usage.clone(),
            ..Default::default()
        };
        // Talk: lines with times use them; the rest are estimated from their words.
        let talk = |e: &vesper_link::history::TranscriptEntry| match (e.from_ms, e.to_ms) {
            (Some(a), Some(b)) if b > a => (b - a) as i64,
            _ => (words(&e.text) as f64 / WORDS_PER_SECOND * 1000.0) as i64,
        };
        for e in &r.transcript {
            match e.speaker {
                Speaker::User => {
                    if !e.aside {
                        m.user_turns += 1;
                    } else {
                        m.asides += 1;
                    }
                    m.user_words += words(&e.text);
                    m.user_talk_ms += talk(e);
                }
                Speaker::Assistant if e.filler => m.fillers += 1,
                Speaker::Assistant => {
                    m.agent_turns += 1;
                    m.agent_words += words(&e.text);
                    m.agent_talk_ms += talk(e);
                    if e.interrupted {
                        m.interruptions += 1;
                    }
                }
                Speaker::Agent => m.agent_events += 1,
            }
        }
        let total_talk = m.user_talk_ms + m.agent_talk_ms;
        m.talk_ratio = (total_talk > 0).then(|| m.user_talk_ms as f64 / total_talk as f64);
        // Quiet between lines that have times.
        let mut timed: Vec<(u64, u64)> = r.transcript.iter().filter(|e| !e.floating).filter_map(|e| Some((e.from_ms?, e.to_ms.unwrap_or(e.from_ms?)))).collect();
        timed.sort_unstable();
        m.longest_silence_ms = timed.windows(2).map(|w| w[1].0 as i64 - w[0].1 as i64).filter(|g| *g > 0).max();
        // Latency: what the user waited for each answer.
        m.response_ms = r.latencies.iter().filter_map(|l| l.response).collect();
        let mut sorted = m.response_ms.clone();
        sorted.sort_unstable();
        m.response_ms_avg = (!sorted.is_empty()).then(|| sorted.iter().sum::<u64>() as f64 / sorted.len() as f64);
        m.response_ms_p50 = percentile(&sorted, 0.5);
        m.response_ms_p95 = percentile(&sorted, 0.95);
        m.first_response_ms = m.response_ms.first().map(|v| *v as f64);
        // What went wrong, from the traced events.
        for ev in &inputs.events {
            match ev["event"]["type"].as_str().unwrap_or_default() {
                "error" | "fatal" => m.errors += 1,
                "warn" => m.warnings += 1,
                "provider_failover" => m.failovers += 1,
                "stage_restarted" => m.stage_restarts += 1,
                "turn_judge_failed" => m.judge_failures += 1,
                "conversation_ended" => m.goal_reached = ev["event"]["data"]["success"].as_bool().or(m.goal_reached),
                _ => {}
            }
        }
        m
    }

    /// Interruptions per reply (0 when VESPER never replied).
    pub fn interruption_rate(&self) -> f64 {
        if self.agent_turns == 0 {
            0.0
        } else {
            self.interruptions as f64 / self.agent_turns as f64
        }
    }
}

/// How a call went, measured: 0–100 overall and per part, each part saying
/// why. Parts without data are left out and the rest re-weighted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Quality {
    pub score: f64,
    pub parts: Vec<QualityPart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QualityPart {
    pub name: String,
    pub score: f64,
    pub weight: f64,
    pub why: String,
}

/// Linear from 100 at `good` to 0 at `bad`.
fn scale(value: f64, good: f64, bad: f64) -> f64 {
    (100.0 * (bad - value) / (bad - good)).clamp(0.0, 100.0)
}

impl Quality {
    /// `sentiment_end`: the user's mood at the end of the call (-1..1), if known.
    pub fn measure(m: &CallMetrics, sentiment_end: Option<f64>) -> Self {
        let mut parts = Vec::new();
        if let Some(p50) = m.response_ms_p50 {
            parts.push(QualityPart { name: "responsiveness".into(), score: scale(p50, 800.0, 3_500.0), weight: 0.30, why: format!("answers came {:.1} s after the user stopped (median)", p50 / 1000.0) });
        }
        if m.agent_turns > 0 {
            let rate = m.interruption_rate();
            parts.push(QualityPart { name: "turn-taking".into(), score: scale(rate, 0.0, 0.6), weight: 0.20, why: format!("{} of {} replies were cut off", m.interruptions, m.agent_turns) });
        }
        let faults = m.errors as f64 + 0.5 * m.failovers as f64 + 0.5 * m.stage_restarts as f64 + 0.25 * m.judge_failures as f64;
        parts.push(QualityPart {
            name: "reliability".into(),
            score: scale(faults, 0.0, 4.0),
            weight: 0.20,
            why: if faults == 0.0 { "nothing failed".into() } else { format!("{} errors, {} provider failovers, {} restarts", m.errors, m.failovers, m.stage_restarts) },
        });
        if let Some(ratio) = m.talk_ratio {
            // A conversation, not a monologue either way: ideal near 40 % user.
            parts.push(QualityPart { name: "balance".into(), score: scale((ratio - 0.4).abs(), 0.1, 0.5), weight: 0.10, why: format!("the user spoke {:.0} % of the time", ratio * 100.0) });
        }
        if let Some(s) = sentiment_end {
            parts.push(QualityPart { name: "mood".into(), score: ((s + 1.0) * 50.0).clamp(0.0, 100.0), weight: 0.20, why: format!("the user's mood at the end: {s:+.2}") });
        }
        if let Some(goal) = m.goal_reached {
            parts.push(QualityPart { name: "goal".into(), score: if goal { 100.0 } else { 0.0 }, weight: 0.20, why: if goal { "the call flow reached its goal".into() } else { "the call flow ended without its goal".into() } });
        }
        let weight: f64 = parts.iter().map(|p| p.weight).sum();
        let score = if weight > 0.0 { parts.iter().map(|p| p.score * p.weight).sum::<f64>() / weight } else { 0.0 };
        Self { score: (score * 10.0).round() / 10.0, parts }
    }
}
