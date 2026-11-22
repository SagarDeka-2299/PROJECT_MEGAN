// A realistic /api/insight/dashboard answer for tests and design checks
// (never imported by the app). Calls are generated deterministically, then
// bucketed the way vesper_insight::trends does (fixed time-zone offset,
// every bucket present even when empty).

import type { Dashboard, Overview, TrendPoint } from '../../../lib/api';

type Bucket = 'hour' | 'day' | 'week' | 'month';

const EMOS = ['neutral', 'interest', 'joy', 'gratitude', 'confusion', 'impatience', 'frustration', 'surprise', 'anger', 'sadness', 'fear'];
const EMO_WEIGHT = [40, 18, 9, 8, 8, 6, 5, 3, 1.5, 1, 0.5];
const NEG = ['confusion', 'impatience', 'frustration', 'anger', 'sadness', 'fear'];
const CHANNELS = ['webrtc', 'browser', 'phone', 'local'];
const CH_WEIGHT = [46, 22, 26, 6];
const OUTCOMES = ['resolved', 'partially_resolved', 'unresolved', 'abandoned', 'informational', 'unknown'];
const OUT_WEIGHT = [52, 14, 9, 5, 16, 4];
const TOPICS = ['opening hours', 'booking a table', 'order status', 'refund', 'delivery area', 'menu allergens', 'gift cards', 'parking', 'cancellations', 'private events', 'loyalty points', 'job applications'];
const ISSUES: [string, string][] = [
  ['latency', 'A 3.4 s pause before answering the price question'],
  ['interruption', 'The caller cut VESPER off twice while it listed options'],
  ['verbosity', 'Read out all eight opening times instead of today’s'],
  ['misunderstanding', 'Heard “fourteen” as “forty” for the party size'],
  ['repetition', 'Asked for the booking name twice'],
  ['tone', 'Sounded cheerful while the caller was upset about a refund'],
  ['wrong_answer', 'Gave last year’s holiday hours'],
];
const SUMMARIES = [
  'Caller booked a table for four on Friday at 19:30.',
  'Asked whether the kitchen can cook gluten-free; VESPER explained the options.',
  'Wanted a refund for a late delivery; VESPER logged a request for the manager.',
  'Checked opening hours for the bank holiday.',
  'Asked about parking near the restaurant.',
  'Moved a booking from Saturday to Sunday.',
  'Hung up after a long pause while VESPER looked up the order.',
  'Asked if the restaurant hosts private events for 30 people.',
];

/** Mulberry32: the same numbers every run. */
function rng(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function weighted<T>(r: () => number, items: T[], weights: number[]): T {
  const total = weights.reduce((a, b) => a + b, 0);
  let x = r() * total;
  for (let i = 0; i < items.length; i++) {
    x -= weights[i];
    if (x <= 0) return items[i];
  }
  return items[items.length - 1];
}

export interface FakeCall {
  call_id: string;
  started_at_ms: number;
  duration_ms: number;
  channel: string;
  quality: number;
  judged_quality: number | null;
  sentiment_avg: number | null;
  sentiment_end: number | null;
  response_p50_ms: number | null;
  response_p95_ms: number | null;
  interruptions: number;
  user_turns: number;
  errors: number;
  failovers: number;
  cost_usd: number;
  tokens: number;
  outcome: string;
  resolved: boolean | null;
  goal_reached: boolean | null;
  csat: number | null;
  dominant_emotion: string;
  summary: string;
  lines: { at_frac: number; sentiment: number; emotion: string }[];
  topics: string[];
  issues: [string, string][];
}

const DAY = 86_400_000;
const HOUR_PROFILE = [0, 0, 0, 0, 0, 0, 0.2, 0.5, 1.2, 2, 2.4, 2.6, 3.2, 3, 2.2, 1.8, 1.9, 2.4, 3.4, 3.6, 2.6, 1.4, 0.6, 0.2];

/** Calls between `from` and `to` (one stream for all ranges, so ranges agree). */
export function fakeCalls(from: number, to: number, tz = 0, seed = 7): FakeCall[] {
  const out: FakeCall[] = [];
  const firstDay = Math.floor((from + tz * 60_000) / DAY);
  const lastDay = Math.floor((to - 1 + tz * 60_000) / DAY);
  for (let day = firstDay; day <= lastDay; day++) {
    const r = rng(seed * 100_003 + day);
    const weekday = (new Date(day * DAY).getUTCDay() + 6) % 7;
    const growth = 1 + Math.max(0, day - 20_000) / 900;
    const quiet = day % 17 === 0 ? 0 : 1; // the occasional day without calls
    const n = Math.round((weekday >= 5 ? 5 : 11) * growth * (0.6 + r() * 0.8) * quiet);
    for (let i = 0; i < n; i++) {
      const hour = weighted(r, HOUR_PROFILE.map((_, h) => h), HOUR_PROFILE);
      const start = day * DAY - tz * 60_000 + hour * 3_600_000 + Math.floor(r() * 3_600_000);
      if (start < from || start >= to) continue;
      const duration = Math.round((40 + r() * 260 + (r() < 0.1 ? 400 : 0)) * 1000);
      const p50 = 650 + r() * 900 + (r() < 0.08 ? 2600 : 0);
      const quality = Math.max(18, Math.min(99, 88 - (p50 - 900) / 60 - r() * 18));
      const nLines = 3 + Math.floor(r() * 9);
      const lines = Array.from({ length: nLines }, (_, k) => {
        const emotion = weighted(r, EMOS, EMO_WEIGHT);
        const base = NEG.includes(emotion) ? -0.35 - r() * 0.5 : emotion === 'neutral' ? r() * 0.3 - 0.1 : 0.2 + r() * 0.6;
        return { at_frac: (k + 0.5) / nLines, sentiment: Math.max(-1, Math.min(1, base + (k / nLines) * 0.15)), emotion };
      });
      const avg = lines.reduce((a, l) => a + l.sentiment, 0) / lines.length;
      const outcome = weighted(r, OUTCOMES, OUT_WEIGHT);
      const counts: Record<string, number> = {};
      for (const l of lines) counts[l.emotion] = (counts[l.emotion] ?? 0) + 1;
      const dominant = Object.entries(counts).sort((a, b) => b[1] - a[1])[0][0];
      out.push({
        call_id: `c${day}-${i}-${Math.floor(r() * 1e6).toString(36)}`,
        started_at_ms: start,
        duration_ms: duration,
        channel: weighted(r, CHANNELS, CH_WEIGHT),
        quality: Math.round(quality * 10) / 10,
        judged_quality: r() < 0.92 ? Math.round(Math.max(10, Math.min(100, quality + (r() - 0.5) * 20))) : null,
        sentiment_avg: Math.round(avg * 100) / 100,
        sentiment_end: Math.round(lines[lines.length - 1].sentiment * 100) / 100,
        response_p50_ms: Math.round(p50),
        response_p95_ms: Math.round(p50 * (1.5 + r())),
        interruptions: r() < 0.3 ? 1 + Math.floor(r() * 3) : 0,
        user_turns: lines.length,
        errors: r() < 0.04 ? 1 : 0,
        failovers: r() < 0.02 ? 1 : 0,
        cost_usd: Math.round((0.004 + duration / 1000 / 60 * 0.011) * 10_000) / 10_000,
        tokens: Math.round(900 + duration / 40),
        outcome,
        resolved: outcome === 'resolved' ? true : outcome === 'unknown' || outcome === 'informational' ? null : false,
        goal_reached: r() < 0.25 ? r() < 0.7 : null,
        csat: r() < 0.85 ? Math.round((3 + avg * 2 + r()) * 10) / 10 : null,
        dominant_emotion: dominant,
        summary: SUMMARIES[Math.floor(r() * SUMMARIES.length)],
        lines,
        topics: [TOPICS[Math.floor(Math.pow(r(), 1.6) * TOPICS.length)]],
        issues: r() < 0.35 ? [ISSUES[Math.floor(Math.pow(r(), 1.4) * ISSUES.length)]] : [],
      });
    }
  }
  return out.sort((a, b) => a.started_at_ms - b.started_at_ms);
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];

function bucketStart(ms: number, bucket: Bucket, tz: number): number {
  const d = new Date(ms + tz * 60_000);
  let t: number;
  switch (bucket) {
    case 'hour':
      t = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCHours());
      break;
    case 'day':
      t = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate());
      break;
    case 'week':
      t = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate() - ((d.getUTCDay() + 6) % 7));
      break;
    case 'month':
      t = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1);
      break;
  }
  return t - tz * 60_000;
}

function nextStart(start: number, bucket: Bucket, tz: number): number {
  if (bucket === 'hour') return start + 3_600_000;
  if (bucket === 'day') return start + DAY;
  if (bucket === 'week') return start + 7 * DAY;
  const d = new Date(start + tz * 60_000);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 1) - tz * 60_000;
}

function label(start: number, bucket: Bucket, tz: number): string {
  const d = new Date(start + tz * 60_000);
  const md = `${MONTHS[d.getUTCMonth()]} ${d.getUTCDate()}`;
  if (bucket === 'hour') return `${md} ${String(d.getUTCHours()).padStart(2, '0')}:00`;
  if (bucket === 'day') return `${DAYS[d.getUTCDay()]} ${md}`;
  if (bucket === 'week') return `Week of ${md}`;
  return `${MONTHS[d.getUTCMonth()]} ${d.getUTCFullYear()}`;
}

const mean = (v: (number | null)[]) => {
  const x = v.filter((n): n is number => n !== null);
  return x.length ? Math.round((x.reduce((a, b) => a + b, 0) / x.length) * 100) / 100 : null;
};
const median = (v: (number | null)[], q = 0.5) => {
  const x = v.filter((n): n is number => n !== null).sort((a, b) => a - b);
  return x.length ? x[Math.min(x.length - 1, Math.floor(q * x.length))] : null;
};
const rate = (v: (boolean | null)[]) => {
  const x = v.filter((b): b is boolean => b !== null);
  return x.length ? Math.round((x.filter(Boolean).length / x.length) * 1000) / 1000 : null;
};

function point(start: number, lbl: string, calls: FakeCall[]): TrendPoint {
  const n = calls.length;
  return {
    start_ms: start,
    label: lbl,
    calls: n,
    minutes: Math.round(calls.reduce((a, c) => a + c.duration_ms, 0) / 600) / 100,
    avg_duration_s: n ? Math.round(calls.reduce((a, c) => a + c.duration_ms, 0) / n / 100) / 10 : null,
    quality: mean(calls.map((c) => c.quality)),
    judged_quality: mean(calls.map((c) => c.judged_quality)),
    sentiment: mean(calls.map((c) => c.sentiment_avg)),
    sentiment_end: mean(calls.map((c) => c.sentiment_end)),
    response_p50_ms: median(calls.map((c) => c.response_p50_ms)),
    response_p95_ms: median(calls.map((c) => c.response_p95_ms), 0.95),
    interruptions_per_call: n ? Math.round((calls.reduce((a, c) => a + c.interruptions, 0) / n) * 100) / 100 : null,
    user_turns_per_call: n ? Math.round((calls.reduce((a, c) => a + c.user_turns, 0) / n) * 10) / 10 : null,
    errors: calls.reduce((a, c) => a + c.errors, 0),
    failovers: calls.reduce((a, c) => a + c.failovers, 0),
    cost_usd: Math.round(calls.reduce((a, c) => a + c.cost_usd, 0) * 10_000) / 10_000,
    tokens: calls.reduce((a, c) => a + c.tokens, 0),
    resolved_rate: rate(calls.map((c) => c.resolved)),
    goal_rate: rate(calls.map((c) => c.goal_reached)),
    csat: mean(calls.map((c) => c.csat)),
  };
}

function overview(calls: FakeCall[]): Overview {
  const p = point(0, '', calls);
  const lines = calls.flatMap((c) => c.lines);
  return {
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
    negative_share: lines.length ? Math.round((lines.filter((l) => NEG.includes(l.emotion)).length / lines.length) * 1000) / 1000 : null,
  };
}

/** The dashboard for a period, like vesperd answers it. */
export function makeDashboard({ bucket = 'day', from, to, tz = 0, seed = 7 }: { bucket?: Bucket; from: number; to: number; tz?: number; seed?: number }): Dashboard {
  const calls = fakeCalls(from, to, tz, seed);
  const prev = fakeCalls(from - (to - from), from, tz, seed);
  const series: TrendPoint[] = [];
  const emotion_series: Dashboard['emotion_series'] = [];
  for (let s = bucketStart(from, bucket, tz); s < to; s = nextStart(s, bucket, tz)) {
    const e = nextStart(s, bucket, tz);
    const inside = calls.filter((c) => c.started_at_ms >= s && c.started_at_ms < e);
    series.push(point(s, label(s, bucket, tz), inside));
    const lines = inside.flatMap((c) => c.lines);
    const counts: Record<string, number> = {};
    for (const l of lines) counts[l.emotion] = (counts[l.emotion] ?? 0) + 1;
    emotion_series.push({ start_ms: s, label: label(s, bucket, tz), counts, negative_share: lines.length ? Math.round((lines.filter((l) => NEG.includes(l.emotion)).length / lines.length) * 1000) / 1000 : null });
  }
  const heat = Array.from({ length: 7 }, () => new Array(24).fill(0));
  const heatMin = Array.from({ length: 7 }, () => new Array(24).fill(0));
  const emotions: Record<string, number> = {};
  const sentiment_histogram = new Array(10).fill(0);
  const quality_histogram = new Array(10).fill(0);
  const latency_histogram = new Array(11).fill(0);
  const channels: Record<string, number> = {};
  const outcomes: Record<string, number> = {};
  const topics: Record<string, number> = {};
  const issues: Record<string, [number, string]> = {};
  const arc = Array.from({ length: 10 }, () => [0, 0]);
  for (const c of calls) {
    const d = new Date(c.started_at_ms + tz * 60_000);
    const wd = (d.getUTCDay() + 6) % 7;
    heat[wd][d.getUTCHours()] += 1;
    heatMin[wd][d.getUTCHours()] = Math.round((heatMin[wd][d.getUTCHours()] + c.duration_ms / 60_000) * 100) / 100;
    for (const l of c.lines) {
      emotions[l.emotion] = (emotions[l.emotion] ?? 0) + 1;
      sentiment_histogram[Math.min(9, Math.max(0, Math.floor(((l.sentiment + 1) / 2) * 10)))] += 1;
      const i = Math.min(9, Math.floor(l.at_frac * 10));
      arc[i][0] += l.sentiment;
      arc[i][1] += 1;
    }
    quality_histogram[Math.min(9, Math.floor(c.quality / 10))] += 1;
    if (c.response_p50_ms !== null) latency_histogram[Math.min(10, Math.floor(c.response_p50_ms / 500))] += 1;
    channels[c.channel] = (channels[c.channel] ?? 0) + 1;
    outcomes[c.outcome] = (outcomes[c.outcome] ?? 0) + 1;
    for (const t of c.topics) topics[t] = (topics[t] ?? 0) + 1;
    for (const [k, ex] of c.issues) issues[k] = [(issues[k]?.[0] ?? 0) + 1, ex];
  }
  return {
    overview: overview(calls),
    previous: overview(prev),
    series,
    heatmap: { calls: heat, minutes: heatMin, max_calls: Math.max(0, ...heat.flat()) },
    emotions,
    emotion_series,
    sentiment_histogram,
    quality_histogram,
    latency_histogram,
    channels,
    outcomes,
    topics: Object.entries(topics).sort((a, b) => b[1] - a[1]).slice(0, 12),
    issues: Object.entries(issues).sort((a, b) => b[1][0] - a[1][0]).slice(0, 12).map(([k, [n, ex]]) => [k, n, ex] as [string, number, string]),
    mood_arc: arc.map(([s, n]) => (n ? Math.round((s / n) * 100) / 100 : null)),
    recent: calls
      .slice(-25)
      .reverse()
      .map((c) => ({
        call_id: c.call_id,
        started_at_ms: c.started_at_ms,
        ended_at_ms: c.started_at_ms + c.duration_ms,
        duration_ms: c.duration_ms,
        channel: c.channel,
        direction: c.channel === 'phone' ? 'inbound' : 'browser',
        flow: null,
        user_turns: c.user_turns,
        agent_turns: c.user_turns,
        interruptions: c.interruptions,
        asides: 0,
        fillers: 1,
        errors: c.errors,
        failovers: c.failovers,
        response_p50_ms: c.response_p50_ms,
        response_p95_ms: c.response_p95_ms,
        talk_ratio: 0.42,
        goal_reached: c.goal_reached,
        cost_usd: c.cost_usd,
        tokens_in: c.tokens,
        tokens_out: Math.round(c.tokens / 5),
        quality: c.quality,
        judged_quality: c.judged_quality,
        sentiment_avg: c.sentiment_avg,
        sentiment_start: c.lines[0].sentiment,
        sentiment_end: c.sentiment_end,
        sentiment_min: Math.min(...c.lines.map((l) => l.sentiment)),
        dominant_emotion: c.dominant_emotion,
        outcome: c.outcome,
        resolved: c.resolved,
        csat: c.csat,
        summary: c.summary,
      })),
  };
}

/** Fixed "now" for tests: Sat Nov 22 2026 15:00 UTC. */
export const FIXTURE_NOW = Date.UTC(2026, 10, 22, 15, 0);

/** Thirty days by day, UTC. */
export const DASHBOARD_30D: Dashboard = makeDashboard({ bucket: 'day', from: Date.UTC(2026, 9, 24), to: FIXTURE_NOW, tz: 0 });

/** A dashboard with no analysed call. */
export function emptyDashboard(bucket: Bucket, from: number, to: number, tz = 0): Dashboard {
  const d = makeDashboard({ bucket, from, to, tz, seed: 7 });
  const zero = makeDashboard({ bucket, from: 0, to: 1, tz });
  return {
    ...zero,
    overview: zero.overview,
    previous: zero.previous,
    series: d.series.map((p) => point(p.start_ms, p.label, [])),
    emotion_series: d.emotion_series.map((p) => ({ ...p, counts: {}, negative_share: null })),
  };
}
