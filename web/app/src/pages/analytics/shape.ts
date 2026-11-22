// Turning a Dashboard answer into what the charts draw: tick labels per
// bucket, KPI deltas, chart rows (empty buckets kept as zeros or gaps),
// emotion shares, heatmap levels, histogram labels and the daily calendar.

import type { Dashboard, Overview, TrendPoint } from '../../lib/api';
import { change, clock, count, duration, ms, percent, signed, usd } from '../../lib/format';
import type { Bucket } from './range';

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const WEEKDAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

/** A time's calendar fields in a zone `tz` minutes east of UTC (as the server buckets them). */
export function inZone(ms: number, tz: number) {
  const d = new Date(ms + tz * 60_000);
  return { year: d.getUTCFullYear(), month: d.getUTCMonth(), day: d.getUTCDate(), hour: d.getUTCHours(), weekday: (d.getUTCDay() + 6) % 7 };
}

/** YYYY-MM-DD of a time in zone `tz`. */
export function dayKeyAt(ms: number, tz: number): string {
  const z = inZone(ms, tz);
  return `${z.year}-${String(z.month + 1).padStart(2, '0')}-${String(z.day).padStart(2, '0')}`;
}

/** A short axis label for a bucket starting at `start`: "14:00", "Nov 3", "Nov '26". */
export function tickLabel(start: number, bucket: Bucket, tz: number): string {
  const z = inZone(start, tz);
  switch (bucket) {
    case 'hour':
      return z.hour === 0 ? `${MONTHS[z.month]} ${z.day}` : `${String(z.hour).padStart(2, '0')}:00`;
    case 'day':
    case 'week':
      return `${MONTHS[z.month]} ${z.day}`;
    case 'month':
      return `${MONTHS[z.month]} '${String(z.year).slice(2)}`;
  }
}

// ── KPIs ─────────────────────────────────────────────────────────────────

export type Better = 'up' | 'down' | 'none';

export interface Kpi {
  key: string;
  label: string;
  value: string;
  unit?: string;
  /** Change vs the previous period, as a fraction (for the arrow). */
  change: number | null;
  better: Better;
  trend: (number | null)[];
  hint: string;
}

/**
 * The change from `prev` to `now`. `relative`: as a fraction of `prev`.
 * `points`: the plain difference on a 0..1 scale (rates); `scale`: the
 * difference as a share of a scale's width (sentiment −1..1 → width 2).
 */
export function delta(now: number | null | undefined, prev: number | null | undefined, mode: 'relative' | 'points' | { scale: number } = 'relative'): number | null {
  if (now === null || now === undefined || prev === null || prev === undefined) return null;
  if (mode === 'relative') return change(now, prev);
  if (mode === 'points') return now - prev;
  return (now - prev) / mode.scale;
}

/** An average per bucket for a sparkline: a gap where the bucket had no calls. */
const pick = (series: TrendPoint[], f: (p: TrendPoint) => number | null) => series.map((p) => (p.calls > 0 ? f(p) : null));

export function kpis(d: Dashboard): Kpi[] {
  const o: Overview = d.overview;
  const p: Overview = d.previous;
  const s = d.series;
  const negShare = d.emotion_series.map((e) => e.negative_share);
  const prevText = (v: string) => `Previous period: ${v}.`;
  return [
    { key: 'calls', label: 'Calls', value: count(o.calls), change: delta(o.calls, p.calls), better: 'none', trend: s.map((x) => x.calls), hint: `Calls that ended in the period. ${prevText(count(p.calls))}` },
    { key: 'minutes', label: 'Talk minutes', value: count(Math.round(o.minutes)), unit: 'min', change: delta(o.minutes, p.minutes), better: 'none', trend: s.map((x) => x.minutes), hint: `Minutes on calls. ${prevText(count(Math.round(p.minutes)))}` },
    { key: 'avg', label: 'Average call', value: o.avg_duration_s === null ? '–' : clock(o.avg_duration_s), unit: o.avg_duration_s === null ? undefined : 'min:s', change: delta(o.avg_duration_s, p.avg_duration_s), better: 'none', trend: pick(s, (x) => x.avg_duration_s), hint: `Mean call length. ${prevText(duration(p.avg_duration_s))}` },
    { key: 'quality', label: 'Measured quality', value: o.quality === null ? '–' : o.quality.toFixed(0), unit: o.quality === null ? undefined : '/100', change: delta(o.quality, p.quality), better: 'up', trend: pick(s, (x) => x.quality), hint: `Quality scored from the call's measurements (answer delay, interruptions, errors, mood). ${prevText(p.quality?.toFixed(0) ?? '–')}` },
    { key: 'judged', label: 'Judged quality', value: o.judged_quality === null ? '–' : o.judged_quality.toFixed(0), unit: o.judged_quality === null ? undefined : '/100', change: delta(o.judged_quality, p.judged_quality), better: 'up', trend: pick(s, (x) => x.judged_quality), hint: `Quality as the analysis model judged it from the transcript. ${prevText(p.judged_quality?.toFixed(0) ?? '–')}` },
    { key: 'sentiment', label: 'Caller sentiment', value: signed(o.sentiment), change: delta(o.sentiment, p.sentiment, { scale: 2 }), better: 'up', trend: pick(s, (x) => x.sentiment), hint: `Average mood of the caller's lines, −1 (very negative) to +1 (very positive); the change is in shares of that scale. ${prevText(signed(p.sentiment))}` },
    { key: 'delay', label: 'Median answer delay', value: ms(o.response_p50_ms), change: delta(o.response_p50_ms, p.response_p50_ms), better: 'down', trend: pick(s, (x) => x.response_p50_ms), hint: `From the caller stopping to VESPER's first sound (lower is better). ${prevText(ms(p.response_p50_ms))}` },
    { key: 'resolved', label: 'Resolved', value: percent(o.resolved_rate), change: delta(o.resolved_rate, p.resolved_rate, 'points'), better: 'up', trend: pick(s, (x) => x.resolved_rate), hint: `Share of calls whose request was resolved; the change is in percentage points. ${prevText(percent(p.resolved_rate))}` },
    { key: 'interruptions', label: 'Interruptions / call', value: o.interruptions_per_call === null ? '–' : o.interruptions_per_call.toFixed(1), change: delta(o.interruptions_per_call, p.interruptions_per_call), better: 'down', trend: pick(s, (x) => x.interruptions_per_call), hint: `Times the caller cut VESPER off, per call (lower is better). ${prevText(p.interruptions_per_call?.toFixed(1) ?? '–')}` },
    { key: 'negative', label: 'Negative emotion', value: percent(o.negative_share), change: delta(o.negative_share, p.negative_share, 'points'), better: 'down', trend: negShare, hint: `Share of the caller's lines with a negative emotion (confusion, impatience, frustration, anger, sadness, fear); lower is better, the change is in points. ${prevText(percent(p.negative_share))}` },
    { key: 'cost', label: 'Cost', value: usd(o.cost_usd), change: delta(o.cost_usd, p.cost_usd), better: 'down', trend: s.map((x) => x.cost_usd), hint: `Provider cost of the calls (LLM, speech, analysis). ${prevText(usd(p.cost_usd))}` },
  ];
}

// ── Trend rows ───────────────────────────────────────────────────────────

export interface TrendRow extends TrendPoint {
  tick: string;
  /** p50/p95 in seconds (null: no answers in the bucket). */
  p50_s: number | null;
  p95_s: number | null;
  resolved_pct: number | null;
  goal_pct: number | null;
}

/** One row per bucket, empty buckets included (counts 0, averages null → a gap). */
export function trendRows(series: TrendPoint[], bucket: Bucket, tz: number): TrendRow[] {
  const pct = (v: number | null) => (v === null ? null : Math.round(v * 1000) / 10);
  const sec = (v: number | null) => (v === null ? null : Math.round(v / 10) / 100);
  return series.map((p) => ({
    ...p,
    minutes: Math.round(p.minutes * 10) / 10,
    tick: tickLabel(p.start_ms, bucket, tz),
    p50_s: sec(p.response_p50_ms),
    p95_s: sec(p.response_p95_ms),
    resolved_pct: pct(p.resolved_rate),
    goal_pct: pct(p.goal_rate),
  }));
}

/** "peak 14 on Tue Nov 4; total 52" style summaries for screen readers. */
export function peakOf<T extends { label: string }>(rows: T[], f: (r: T) => number | null): { label: string; value: number } | null {
  let best: { label: string; value: number } | null = null;
  for (const r of rows) {
    const v = f(r);
    if (v !== null && Number.isFinite(v) && (!best || v > best.value)) best = { label: r.label, value: v };
  }
  return best;
}

export function meanOf<T>(rows: T[], f: (r: T) => number | null): number | null {
  const v = rows.map(f).filter((x): x is number => x !== null && Number.isFinite(x));
  return v.length ? v.reduce((a, b) => a + b, 0) / v.length : null;
}

// ── Emotions ─────────────────────────────────────────────────────────────

export const NEGATIVE = ['confusion', 'impatience', 'frustration', 'anger', 'sadness', 'fear'];

export interface EmotionShare {
  emotion: string;
  count: number;
  share: number;
  negative: boolean;
}

/** Emotions by count (most first), with their share of all lines. */
export function emotionDistribution(emotions: Record<string, number>): EmotionShare[] {
  const total = Object.values(emotions).reduce((a, b) => a + b, 0);
  return Object.entries(emotions)
    .filter(([, n]) => n > 0)
    .map(([emotion, n]) => ({ emotion, count: n, share: total ? n / total : 0, negative: NEGATIVE.includes(emotion) }))
    .sort((a, b) => b.count - a.count || a.emotion.localeCompare(b.emotion));
}

/** Per bucket, each emotion's share of that bucket's lines (0..1; an empty bucket has none). */
export function emotionShareRows(series: Dashboard['emotion_series'], bucket: Bucket, tz: number): { rows: Record<string, number | string | null>[]; emotions: string[] } {
  const totals = new Map<string, number>();
  for (const p of series) for (const [e, n] of Object.entries(p.counts)) totals.set(e, (totals.get(e) ?? 0) + n);
  const emotions = [...totals.entries()].filter(([, n]) => n > 0).sort((a, b) => b[1] - a[1]).map(([e]) => e);
  const rows = series.map((p) => {
    const sum = Object.values(p.counts).reduce((a, b) => a + b, 0);
    const row: Record<string, number | string | null> = { label: p.label, tick: tickLabel(p.start_ms, bucket, tz), lines: sum, negative_pct: p.negative_share === null ? null : Math.round(p.negative_share * 1000) / 10 };
    for (const e of emotions) row[e] = sum ? (p.counts[e] ?? 0) / sum : 0;
    return row;
  });
  return { rows, emotions };
}

// ── Heatmap ──────────────────────────────────────────────────────────────

/** Intensity level 0..4 of `v` against `max` (0 only for no calls; any call shows). */
export function heatLevel(v: number, max: number): number {
  if (!(v > 0) || !(max > 0)) return 0;
  return Math.min(4, Math.max(1, Math.ceil((v / max) * 4)));
}

/** The colour mix (percent of the accent) for each level. */
export const HEAT_MIX = [0, 22, 45, 70, 100];

/** The busiest weekday × hour slot and the busiest weekday and hour overall. */
export function heatmapSummary(grid: number[][]): { total: number; slot: { weekday: string; hour: number; value: number } | null; weekday: string | null; hour: number | null } {
  let total = 0;
  let slot: { weekday: string; hour: number; value: number } | null = null;
  const byDay = new Array(7).fill(0);
  const byHour = new Array(24).fill(0);
  grid.forEach((row, d) =>
    row.forEach((v, h) => {
      total += v;
      byDay[d] += v;
      byHour[h] += v;
      if (v > 0 && (!slot || v > slot.value)) slot = { weekday: WEEKDAYS[d], hour: h, value: v };
    }),
  );
  const maxDay = Math.max(...byDay);
  const maxHour = Math.max(...byHour);
  return { total, slot, weekday: total ? WEEKDAYS[byDay.indexOf(maxDay)] : null, hour: total ? byHour.indexOf(maxHour) : null };
}

export const WEEKDAY_NAMES = WEEKDAYS;

/** "14:00–15:00". */
export const hourSpan = (h: number) => `${String(h).padStart(2, '0')}:00–${String((h + 1) % 24).padStart(2, '0')}:00`;

// ── Histograms ───────────────────────────────────────────────────────────

export function sentimentBins(hist: number[]): { label: string; mid: number; value: number }[] {
  return hist.map((value, i) => {
    const lo = -1 + i * 0.2;
    return { label: `${signed(lo, 1)} to ${signed(lo + 0.2, 1)}`, mid: lo + 0.1, value };
  });
}

export function qualityBins(hist: number[]): { label: string; mid: number; value: number }[] {
  return hist.map((value, i) => ({ label: `${i * 10}–${i * 10 + 10}`, mid: i * 10 + 5, value }));
}

export function latencyBins(hist: number[]): { label: string; value: number; slow: boolean }[] {
  return hist.map((value, i) => {
    const last = i === hist.length - 1;
    const lo = (i * 0.5).toFixed(1).replace(/\.0$/, '');
    const hi = ((i + 1) * 0.5).toFixed(1).replace(/\.0$/, '');
    return { label: last ? `${lo} s+` : `${lo}–${hi} s`, value, slow: i * 0.5 >= 2 };
  });
}

/** The mood arc: average mood per tenth of the call. */
export function moodArcRows(arc: (number | null)[]): { label: string; mood: number | null }[] {
  return arc.map((mood, i) => ({ label: i === 0 ? 'Start' : i === arc.length - 1 ? 'End' : `${i * 10}%`, mood }));
}

/** How the mood moved from the first to the last tenth that has lines. */
export function moodArcChange(arc: (number | null)[]): { start: number; end: number; change: number } | null {
  const known = arc.filter((v): v is number => v !== null);
  if (known.length < 2) return null;
  return { start: known[0], end: known[known.length - 1], change: known[known.length - 1] - known[0] };
}

// ── Channels and outcomes ────────────────────────────────────────────────

export const CHANNEL_LABEL: Record<string, string> = {
  webrtc: 'WebRTC (browser)',
  browser: 'WebSocket (browser)',
  phone: 'Phone',
  local: 'Local (mic and speaker)',
  unknown: 'Unknown',
};
const CHANNEL_ORDER = ['webrtc', 'browser', 'phone', 'local', 'unknown'];

export const OUTCOME_LABEL: Record<string, string> = {
  resolved: 'Resolved',
  partially_resolved: 'Partially resolved',
  unresolved: 'Unresolved',
  abandoned: 'Abandoned',
  informational: 'Informational',
  unknown: 'Unknown',
};
export const OUTCOME_ORDER = ['resolved', 'partially_resolved', 'unresolved', 'abandoned', 'informational', 'unknown'];
export const OUTCOME_COLOR: Record<string, string> = {
  resolved: 'var(--success)',
  partially_resolved: 'var(--chart-7)',
  unresolved: 'var(--error)',
  abandoned: 'var(--chart-4)',
  informational: 'var(--info)',
  unknown: 'var(--muted-soft)',
};

function ordered(map: Record<string, number>, order: string[], labels: Record<string, string>) {
  const total = Object.values(map).reduce((a, b) => a + b, 0);
  const keys = [...order.filter((k) => k in map), ...Object.keys(map).filter((k) => !order.includes(k)).sort()];
  return keys.map((key) => ({ key, label: labels[key] ?? key.replace(/[_-]+/g, ' ').replace(/^./, (c) => c.toUpperCase()), count: map[key], share: total ? map[key] / total : 0 }));
}

export const channelRows = (m: Record<string, number>) => ordered(m, CHANNEL_ORDER, CHANNEL_LABEL);
export const outcomeRows = (m: Record<string, number>) => ordered(m, OUTCOME_ORDER, OUTCOME_LABEL);

// ── The daily calendar ───────────────────────────────────────────────────

/** Day-bucket series → `{date, value}` per day (in the series' zone). */
export function dailyActivity(series: Pick<TrendPoint, 'start_ms' | 'calls' | 'minutes'>[], tz: number, metric: 'calls' | 'minutes' = 'calls'): { date: string; value: number }[] {
  return series.map((p) => ({ date: dayKeyAt(p.start_ms, tz), value: metric === 'calls' ? p.calls : Math.round(p.minutes * 10) / 10 }));
}

// ── Provider usage (the classic page's usage and latency cards) ──────────

export const TASK_LABEL: Record<string, string> = {
  stt: 'Transcription (STT)',
  llm: 'LLM',
  tts: 'Voice (TTS)',
  judge: 'System 1 (judge)',
  embed: 'Embeddings',
};
const TASK_ORDER = ['stt', 'llm', 'tts', 'judge', 'embed'];

export function taskLabel(task: string): string {
  if (TASK_LABEL[task]) return TASK_LABEL[task];
  if (task.startsWith('insight-')) return `Insight · ${task.slice(8).replace(/[_-]+/g, ' ')}`;
  return task.replace(/[_-]+/g, ' ').replace(/^./, (c) => c.toUpperCase());
}

/** Tasks in a stable order: the call's own first, then the rest by name. */
export function taskOrder(tasks: string[]): string[] {
  return [...TASK_ORDER.filter((t) => tasks.includes(t)), ...tasks.filter((t) => !TASK_ORDER.includes(t)).sort()];
}

/** Audio time in the unit that reads best. */
export function audioTime(msValue: number): string {
  const s = msValue / 1000;
  if (s < 60) return `${s.toFixed(1)} s`;
  if (s < 3600) return `${(s / 60).toFixed(1)} min`;
  return `${(s / 3600).toFixed(2)} h`;
}

/** Output tokens per second while generating. */
export function tokensPerSecond(l: { output_tokens?: number; generating_ms?: number }): number | null {
  return l.output_tokens && l.generating_ms ? Math.round(l.output_tokens / (l.generating_ms / 1000)) : null;
}

/** Audio produced or consumed per second of provider time ("2.4×" real time). */
export function realtimeSpeed(l: { audio_ms?: number; busy_ms?: number }): number | null {
  return l.audio_ms && l.busy_ms ? l.audio_ms / l.busy_ms : null;
}

/** Whether a dashboard has any analysed call in it (or in the period before). */
export function hasData(d: Dashboard | undefined): boolean {
  return !!d && (d.overview.calls > 0 || d.previous.calls > 0 || d.series.some((p) => p.calls > 0));
}
