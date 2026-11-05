//! Calls over time, for the analytics page: one point per hour, day, week or
//! month (in the viewer's time zone, every bucket present even when empty,
//! so charts never skip), a weekday × hour heatmap, how moods and emotions
//! moved, how quality and latency are spread, and a headline overview
//! compared with the period before.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use crate::affect::NEGATIVE;
use crate::metrics::percentile;
use crate::store::{CallFact, MoodRow, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    Hour,
    Day,
    Week,
    Month,
}

impl Bucket {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "hour" => Bucket::Hour,
            "day" => Bucket::Day,
            "week" => Bucket::Week,
            "month" => Bucket::Month,
            _ => return None,
        })
    }
}

/// `[from_ms, to_ms)` as seen from a time zone `tz_offset_min` minutes east of UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub from_ms: i64,
    pub to_ms: i64,
    pub tz_offset_min: i32,
}

impl Range {
    fn tz(&self) -> FixedOffset {
        FixedOffset::east_opt(self.tz_offset_min.clamp(-14 * 60, 14 * 60) * 60).unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC"))
    }

    /// The same length of time right before this one.
    pub fn previous(&self) -> Self {
        let len = self.to_ms - self.from_ms;
        Self { from_ms: self.from_ms - len, to_ms: self.from_ms, tz_offset_min: self.tz_offset_min }
    }
}

fn local(ms: i64, tz: &FixedOffset) -> DateTime<FixedOffset> {
    tz.timestamp_millis_opt(ms).single().unwrap_or_else(|| tz.timestamp_millis_opt(0).single().expect("epoch"))
}

fn midnight(d: NaiveDate, tz: &FixedOffset) -> DateTime<FixedOffset> {
    tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight")).single().expect("fixed offsets have no gaps")
}

/// The start of the bucket `ms` falls in.
pub fn bucket_start(ms: i64, bucket: Bucket, tz: &FixedOffset) -> DateTime<FixedOffset> {
    let t = local(ms, tz);
    match bucket {
        Bucket::Hour => tz.from_local_datetime(&t.date_naive().and_hms_opt(t.hour(), 0, 0).expect("hour")).single().expect("fixed offset"),
        Bucket::Day => midnight(t.date_naive(), tz),
        Bucket::Week => midnight(t.date_naive() - Duration::days(t.weekday().num_days_from_monday() as i64), tz),
        Bucket::Month => midnight(NaiveDate::from_ymd_opt(t.year(), t.month(), 1).expect("first of the month"), tz),
    }
}

fn next(t: DateTime<FixedOffset>, bucket: Bucket, tz: &FixedOffset) -> DateTime<FixedOffset> {
    match bucket {
        Bucket::Hour => t + Duration::hours(1),
        Bucket::Day => t + Duration::days(1),
        Bucket::Week => t + Duration::days(7),
        Bucket::Month => {
            let (y, m) = if t.month() == 12 { (t.year() + 1, 1) } else { (t.year(), t.month() + 1) };
            midnight(NaiveDate::from_ymd_opt(y, m, 1).expect("first of the month"), tz)
        }
    }
}

fn label(t: DateTime<FixedOffset>, bucket: Bucket) -> String {
    match bucket {
        Bucket::Hour => t.format("%b %-d %H:00").to_string(),
        Bucket::Day => t.format("%a %b %-d").to_string(),
        Bucket::Week => format!("Week of {}", t.format("%b %-d")),
        Bucket::Month => t.format("%b %Y").to_string(),
    }
}

/// One bucket's calls, summed and averaged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub start_ms: i64,
    pub label: String,
    pub calls: u64,
    pub minutes: f64,
    pub avg_duration_s: Option<f64>,
    /// Measured quality, 0..100.
    pub quality: Option<f64>,
    /// As the model judged it, 0..100.
    pub judged_quality: Option<f64>,
    /// The caller's average mood, −1..1.
    pub sentiment: Option<f64>,
    pub sentiment_end: Option<f64>,
    /// The median of the calls' median answer delays.
    pub response_p50_ms: Option<f64>,
    pub response_p95_ms: Option<f64>,
    pub interruptions_per_call: Option<f64>,
    pub user_turns_per_call: Option<f64>,
    pub errors: u64,
    pub failovers: u64,
    pub cost_usd: f64,
    pub tokens: u64,
    pub resolved_rate: Option<f64>,
    pub goal_rate: Option<f64>,
    pub csat: Option<f64>,
}

fn mean(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (mut sum, mut n) = (0.0, 0usize);
    for x in v {
        sum += x;
        n += 1;
    }
    (n > 0).then(|| round(sum / n as f64))
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The calls of one bucket as a point.
pub fn summarize(start_ms: i64, label: String, facts: &[&CallFact]) -> Point {
    let n = facts.len();
    let mut p50s: Vec<u64> = facts.iter().filter_map(|f| f.response_p50_ms).map(|v| v as u64).collect();
    p50s.sort_unstable();
    let mut p95s: Vec<u64> = facts.iter().filter_map(|f| f.response_p95_ms).map(|v| v as u64).collect();
    p95s.sort_unstable();
    let rate = |flags: Vec<bool>| (!flags.is_empty()).then(|| round(flags.iter().filter(|b| **b).count() as f64 / flags.len() as f64));
    Point {
        start_ms,
        label,
        calls: n as u64,
        minutes: round(facts.iter().map(|f| f.duration_ms as f64).sum::<f64>() / 60_000.0),
        avg_duration_s: mean(facts.iter().map(|f| f.duration_ms as f64 / 1000.0)),
        quality: mean(facts.iter().map(|f| f.quality)),
        judged_quality: mean(facts.iter().filter_map(|f| f.judged_quality)),
        sentiment: mean(facts.iter().filter_map(|f| f.sentiment_avg)),
        sentiment_end: mean(facts.iter().filter_map(|f| f.sentiment_end)),
        response_p50_ms: percentile(&p50s, 0.5).map(round),
        response_p95_ms: percentile(&p95s, 0.95).map(round),
        interruptions_per_call: mean(facts.iter().map(|f| f.interruptions as f64)),
        user_turns_per_call: mean(facts.iter().map(|f| f.user_turns as f64)),
        errors: facts.iter().map(|f| f.errors as u64).sum(),
        failovers: facts.iter().map(|f| f.failovers as u64).sum(),
        cost_usd: (facts.iter().map(|f| f.cost_usd).sum::<f64>() * 10_000.0).round() / 10_000.0,
        tokens: facts.iter().map(|f| f.tokens_in + f.tokens_out).sum(),
        resolved_rate: rate(facts.iter().filter_map(|f| f.resolved).collect()),
        goal_rate: rate(facts.iter().filter_map(|f| f.goal_reached).collect()),
        csat: mean(facts.iter().filter_map(|f| f.csat)),
    }
}

/// One point per bucket from `range.from_ms` to `range.to_ms`, empty ones included.
pub fn series(facts: &[CallFact], bucket: Bucket, range: &Range) -> Vec<Point> {
    let tz = range.tz();
    let mut out = Vec::new();
    let mut start = bucket_start(range.from_ms, bucket, &tz);
    let mut guard = 0;
    while start.timestamp_millis() < range.to_ms && guard < 2_000 {
        let end = next(start, bucket, &tz);
        let (a, b) = (start.timestamp_millis(), end.timestamp_millis());
        let inside: Vec<&CallFact> = facts.iter().filter(|f| f.started_at_ms >= a && f.started_at_ms < b).collect();
        out.push(summarize(a, label(start, bucket), &inside));
        start = end;
        guard += 1;
    }
    out
}

/// Calls by weekday (0 = Monday) and hour of the day, in the viewer's time zone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Heatmap {
    pub calls: Vec<Vec<u32>>,
    pub minutes: Vec<Vec<f64>>,
    pub max_calls: u32,
}

pub fn heatmap(facts: &[CallFact], range: &Range) -> Heatmap {
    let tz = range.tz();
    let mut calls = vec![vec![0u32; 24]; 7];
    let mut minutes = vec![vec![0f64; 24]; 7];
    for f in facts {
        let t = local(f.started_at_ms, &tz);
        let (d, h) = (t.weekday().num_days_from_monday() as usize, t.hour() as usize);
        calls[d][h] += 1;
        minutes[d][h] = round(minutes[d][h] + f.duration_ms as f64 / 60_000.0);
    }
    let max_calls = calls.iter().flatten().copied().max().unwrap_or(0);
    Heatmap { calls, minutes, max_calls }
}

/// The emotions of the user's lines per bucket.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EmotionPoint {
    pub start_ms: i64,
    pub label: String,
    pub counts: BTreeMap<String, u64>,
    /// Share of lines with a negative emotion.
    pub negative_share: Option<f64>,
}

/// The headline numbers of a period.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub calls: u64,
    pub minutes: f64,
    pub avg_duration_s: Option<f64>,
    pub quality: Option<f64>,
    pub judged_quality: Option<f64>,
    pub sentiment: Option<f64>,
    pub response_p50_ms: Option<f64>,
    pub resolved_rate: Option<f64>,
    pub goal_rate: Option<f64>,
    pub interruptions_per_call: Option<f64>,
    pub errors: u64,
    pub cost_usd: f64,
    pub csat: Option<f64>,
    /// Share of the user's lines with a negative emotion.
    pub negative_share: Option<f64>,
}

impl From<&Point> for Overview {
    fn from(p: &Point) -> Self {
        Self {
            calls: p.calls,
            minutes: p.minutes,
            avg_duration_s: p.avg_duration_s,
            quality: p.quality,
            judged_quality: p.judged_quality,
            sentiment: p.sentiment,
            response_p50_ms: p.response_p50_ms,
            resolved_rate: p.resolved_rate,
            goal_rate: p.goal_rate,
            interruptions_per_call: p.interruptions_per_call,
            errors: p.errors,
            cost_usd: p.cost_usd,
            csat: p.csat,
            negative_share: None,
        }
    }
}

/// Everything the analytics page shows, in one answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Dashboard {
    pub range: Option<Range>,
    pub bucket: Option<Bucket>,
    pub overview: Overview,
    /// The same numbers for the period before (for the arrows).
    pub previous: Overview,
    pub series: Vec<Point>,
    pub heatmap: Heatmap,
    pub emotions: BTreeMap<String, u64>,
    pub emotion_series: Vec<EmotionPoint>,
    /// User lines by mood: ten bins from −1 to 1.
    pub sentiment_histogram: Vec<u64>,
    /// Calls by measured quality: ten bins from 0 to 100.
    pub quality_histogram: Vec<u64>,
    /// Calls by median answer delay: bins of half a second up to 5 s (the last is "slower").
    pub latency_histogram: Vec<u64>,
    pub channels: BTreeMap<String, u64>,
    pub outcomes: BTreeMap<String, u64>,
    pub topics: Vec<(String, u64)>,
    pub issues: Vec<(String, u64, String)>,
    /// How the caller's mood moves through a call: average by tenth of the call.
    pub mood_arc: Vec<Option<f64>>,
    pub recent: Vec<CallFact>,
}

fn bin(v: f64, lo: f64, hi: f64, bins: usize) -> usize {
    (((v - lo) / (hi - lo) * bins as f64).floor() as isize).clamp(0, bins as isize - 1) as usize
}

/// The analytics page's data for `range`, in buckets of `bucket`.
pub fn dashboard(store: &Store, bucket: Bucket, range: &Range) -> anyhow::Result<Dashboard> {
    let facts = store.facts(range.from_ms, range.to_ms)?;
    let prev_range = range.previous();
    let prev_facts = store.facts(prev_range.from_ms, prev_range.to_ms)?;
    let all: Vec<&CallFact> = facts.iter().collect();
    let mut overview = Overview::from(&summarize(range.from_ms, String::new(), &all));
    let mut previous = Overview::from(&summarize(prev_range.from_ms, String::new(), &prev_facts.iter().collect::<Vec<_>>()));
    // Moods of every user line.
    let moods = store.moods(range.from_ms, range.to_ms)?;
    let negative = |rows: &[MoodRow]| (!rows.is_empty()).then(|| round(rows.iter().filter(|r| NEGATIVE.contains(&r.3.as_str())).count() as f64 / rows.len() as f64));
    overview.negative_share = negative(&moods);
    previous.negative_share = negative(&store.moods(prev_range.from_ms, prev_range.to_ms)?);
    let mut emotions: BTreeMap<String, u64> = BTreeMap::new();
    let mut sentiment_histogram = vec![0u64; 10];
    for (_, _, s, e) in &moods {
        *emotions.entry(e.clone()).or_default() += 1;
        sentiment_histogram[bin(*s, -1.0, 1.0, 10)] += 1;
    }
    let tz = range.tz();
    let emotion_series = series(&facts, bucket, range)
        .iter()
        .map(|p| {
            let end = next(local(p.start_ms, &tz), bucket, &tz).timestamp_millis();
            let rows: Vec<_> = moods.iter().filter(|m| m.0 >= p.start_ms && m.0 < end).cloned().collect();
            let mut counts = BTreeMap::new();
            for r in &rows {
                *counts.entry(r.3.clone()).or_default() += 1;
            }
            EmotionPoint { start_ms: p.start_ms, label: p.label.clone(), counts, negative_share: negative(&rows) }
        })
        .collect();
    let mut quality_histogram = vec![0u64; 10];
    let mut latency_histogram = vec![0u64; 11];
    let mut channels = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    for f in &facts {
        quality_histogram[bin(f.quality, 0.0, 100.0, 10)] += 1;
        if let Some(p50) = f.response_p50_ms {
            latency_histogram[((p50 / 500.0).floor() as usize).min(10)] += 1;
        }
        *channels.entry(f.channel.clone()).or_default() += 1;
        *outcomes.entry(f.outcome.clone().unwrap_or_else(|| "unknown".into())).or_default() += 1;
    }
    // The mood arc: each user line placed at its tenth of its call.
    let durations: std::collections::HashMap<i64, i64> = facts.iter().map(|f| (f.started_at_ms, f.duration_ms.max(1))).collect();
    let mut arc = vec![(0.0, 0usize); 10];
    for (started, at, s, _) in &moods {
        if let (Some(at), Some(dur)) = (at, durations.get(started)) {
            let i = bin(*at as f64 / *dur as f64, 0.0, 1.0, 10);
            arc[i].0 += s;
            arc[i].1 += 1;
        }
    }
    Ok(Dashboard {
        range: Some(*range),
        bucket: Some(bucket),
        overview,
        previous,
        series: series(&facts, bucket, range),
        heatmap: heatmap(&facts, range),
        emotions,
        emotion_series,
        sentiment_histogram,
        quality_histogram,
        latency_histogram,
        channels,
        outcomes,
        topics: store.topics(range.from_ms, range.to_ms, 12)?,
        issues: store.issues(range.from_ms, range.to_ms, 12)?,
        mood_arc: arc.into_iter().map(|(sum, n)| (n > 0).then(|| round(sum / n as f64))).collect(),
        recent: facts.iter().rev().take(25).cloned().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz(min: i32) -> FixedOffset {
        FixedOffset::east_opt(min * 60).unwrap()
    }

    #[test]
    fn buckets_start_where_the_viewer_lives() {
        // 2026-11-05 01:30 UTC is still Nov 4 in New York (−5 h) and already 07:00 in India (+5:30).
        let ms = chrono::Utc.with_ymd_and_hms(2026, 11, 5, 1, 30, 0).unwrap().timestamp_millis();
        assert_eq!(bucket_start(ms, Bucket::Day, &tz(-300)).format("%Y-%m-%d %H:%M").to_string(), "2026-11-04 00:00");
        assert_eq!(bucket_start(ms, Bucket::Day, &tz(330)).format("%Y-%m-%d %H:%M").to_string(), "2026-11-05 00:00");
        // Thursday Nov 5 → week of Monday Nov 2.
        assert_eq!(bucket_start(ms, Bucket::Week, &tz(330)).format("%Y-%m-%d").to_string(), "2026-11-02");
        assert_eq!(bucket_start(ms, Bucket::Month, &tz(330)).format("%Y-%m-%d").to_string(), "2026-11-01");
        assert_eq!(bucket_start(ms, Bucket::Hour, &tz(330)).format("%H:%M").to_string(), "07:00");
        let dec = midnight(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), &tz(0));
        assert_eq!(next(dec, Bucket::Month, &tz(0)).format("%Y-%m-%d").to_string(), "2027-01-01");
    }

    #[test]
    fn a_series_has_every_bucket() {
        let day = 86_400_000;
        let from = chrono::Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap().timestamp_millis();
        let fact = |at: i64, q: f64| CallFact {
            call_id: format!("c{at}"),
            started_at_ms: at,
            ended_at_ms: at + 60_000,
            duration_ms: 60_000,
            channel: "browser".into(),
            direction: String::new(),
            flow: None,
            user_turns: 3,
            agent_turns: 3,
            interruptions: 1,
            asides: 0,
            fillers: 0,
            errors: 0,
            failovers: 0,
            response_p50_ms: Some(900.0),
            response_p95_ms: Some(1500.0),
            talk_ratio: Some(0.4),
            goal_reached: None,
            cost_usd: 0.01,
            tokens_in: 10,
            tokens_out: 5,
            quality: q,
            judged_quality: None,
            sentiment_avg: Some(0.2),
            sentiment_start: None,
            sentiment_end: None,
            sentiment_min: None,
            dominant_emotion: None,
            outcome: Some("resolved".into()),
            resolved: Some(true),
            csat: None,
            summary: None,
        };
        let facts = vec![fact(from + 3_600_000, 80.0), fact(from + 3_600_000 * 2, 60.0), fact(from + 2 * day + 10, 90.0)];
        let range = Range { from_ms: from, to_ms: from + 4 * day, tz_offset_min: 0 };
        let s = series(&facts, Bucket::Day, &range);
        assert_eq!(s.len(), 4);
        assert_eq!(s.iter().map(|p| p.calls).collect::<Vec<_>>(), [2, 0, 1, 0]);
        assert_eq!(s[0].quality, Some(70.0));
        assert_eq!(s[1].quality, None, "an empty day has no average");
        assert_eq!(s[0].minutes, 2.0);
        let h = heatmap(&facts, &range);
        assert_eq!(h.max_calls, 1);
        assert_eq!(h.calls.iter().flatten().sum::<u32>(), 3);
    }
}
