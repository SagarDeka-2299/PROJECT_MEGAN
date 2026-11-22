// The analytics page's period (Today, 7 days … custom dates) and bucket
// (hour/day/week/month), kept in the address as #analytics/<range>/<bucket>
// (custom: #analytics/2026-10-01..2026-10-31/day).

export type RangeId = 'today' | '7d' | '30d' | '90d' | '12m' | 'custom';
export type Bucket = 'hour' | 'day' | 'week' | 'month';

export const RANGES: { id: RangeId; label: string; hint: string }[] = [
  { id: 'today', label: 'Today', hint: 'Since midnight' },
  { id: '7d', label: '7 days', hint: 'The last 7 days, today included' },
  { id: '30d', label: '30 days', hint: 'The last 30 days, today included' },
  { id: '90d', label: '90 days', hint: 'The last 90 days, today included' },
  { id: '12m', label: '12 months', hint: 'The last 12 months' },
  { id: 'custom', label: 'Custom', hint: 'Pick the dates' },
];

export const BUCKETS: { id: Bucket; label: string; per: string }[] = [
  { id: 'hour', label: 'Hour', per: 'hour' },
  { id: 'day', label: 'Day', per: 'day' },
  { id: 'week', label: 'Week', per: 'week' },
  { id: 'month', label: 'Month', per: 'month' },
];

export interface Period {
  range: RangeId;
  bucket: Bucket;
  /** Custom dates, YYYY-MM-DD (inclusive). */
  from?: string;
  to?: string;
}

const DAY = 86_400_000;
const isDate = (s: string | undefined): s is string => !!s && /^\d{4}-\d{2}-\d{2}$/.test(s) && !Number.isNaN(Date.parse(s));

/** Local midnight of `d` (the viewer's clock). */
function midnight(d: Date): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate());
}

function dateFromKey(key: string): Date {
  const [y, m, d] = key.split('-').map(Number);
  return new Date(y, m - 1, d);
}

/** YYYY-MM-DD of a local date. */
export function dateKey(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** `[from, to)` in ms for a period, as of `now`. */
export function bounds(p: Pick<Period, 'range' | 'from' | 'to'>, now = new Date()): { from: number; to: number } {
  const today = midnight(now);
  const end = now.getTime() + 1;
  const back = (days: number) => new Date(today.getFullYear(), today.getMonth(), today.getDate() - days).getTime();
  switch (p.range) {
    case 'today':
      return { from: today.getTime(), to: end };
    case '7d':
      return { from: back(6), to: end };
    case '30d':
      return { from: back(29), to: end };
    case '90d':
      return { from: back(89), to: end };
    case '12m':
      // The first of the month eleven months ago: twelve whole month buckets.
      return { from: new Date(today.getFullYear(), today.getMonth() - 11, 1).getTime(), to: end };
    case 'custom': {
      if (!isDate(p.from) || !isDate(p.to)) return { from: back(29), to: end };
      let [a, b] = [dateFromKey(p.from), dateFromKey(p.to)];
      if (a > b) [a, b] = [b, a];
      const to = new Date(b.getFullYear(), b.getMonth(), b.getDate() + 1).getTime();
      return { from: a.getTime(), to: Math.min(to, end) > a.getTime() ? Math.min(to, end) : to };
    }
  }
}

/** Buckets that make sense for a span (not 8,760 hours, not one month). */
export function allowedBuckets(spanMs: number): Bucket[] {
  const days = spanMs / DAY;
  const out: Bucket[] = [];
  if (days <= 14) out.push('hour');
  if (days <= 400) out.push('day');
  if (days >= 14) out.push('week');
  if (days >= 60) out.push('month');
  return out;
}

/** The bucket a range shows unless told otherwise. */
export function defaultBucket(range: RangeId, spanMs?: number): Bucket {
  switch (range) {
    case 'today':
      return 'hour';
    case '7d':
    case '30d':
      return 'day';
    case '90d':
      return 'week';
    case '12m':
      return 'month';
    case 'custom': {
      const days = (spanMs ?? 30 * DAY) / DAY;
      return days <= 2 ? 'hour' : days <= 62 ? 'day' : days <= 200 ? 'week' : 'month';
    }
  }
}

const RANGE_IDS = RANGES.map((r) => r.id) as string[];
const BUCKET_IDS = BUCKETS.map((b) => b.id) as string[];

/** Read the period from the address parts (anything unknown falls back). */
export function parsePeriod(parts: string[], now = new Date()): Period {
  const [r, b] = parts;
  let p: Period = { range: '30d', bucket: 'day' };
  if (r && r.includes('..')) {
    const [from, to] = r.split('..');
    if (isDate(from) && isDate(to)) p = { range: 'custom', bucket: 'day', from, to };
  } else if (r && RANGE_IDS.includes(r) && r !== 'custom') {
    p = { range: r as RangeId, bucket: 'day' };
  }
  const span = spanOf(p, now);
  const allowed = allowedBuckets(span);
  const wanted = b && BUCKET_IDS.includes(b) ? (b as Bucket) : null;
  const fallback = defaultBucket(p.range, span);
  p.bucket = wanted && allowed.includes(wanted) ? wanted : allowed.includes(fallback) ? fallback : allowed[0];
  return p;
}

/** The address parts for a period. */
export function formatPeriod(p: Period): string[] {
  return [p.range === 'custom' ? `${p.from}..${p.to}` : p.range, p.bucket];
}

export function spanOf(p: Pick<Period, 'range' | 'from' | 'to'>, now = new Date()): number {
  const { from, to } = bounds(p, now);
  return to - from;
}

/** Switch range, keeping the bucket when it still fits, else the range's default. */
export function withRange(p: Period, range: RangeId, now = new Date(), from?: string, to?: string): Period {
  const next: Period = { range, bucket: p.bucket };
  if (range === 'custom') {
    const span = bounds(p, now);
    next.from = from ?? p.from ?? dateKey(new Date(span.from));
    next.to = to ?? p.to ?? dateKey(new Date(span.to - 1));
  }
  const s = spanOf(next, now);
  next.bucket = range === p.range && allowedBuckets(s).includes(p.bucket) ? p.bucket : defaultBucket(range, s);
  if (!allowedBuckets(s).includes(next.bucket)) next.bucket = allowedBuckets(s)[0];
  return next;
}

/** "Nov 3 – Nov 22, 2026" for the subtitle. */
export function describeBounds(b: { from: number; to: number }): string {
  const a = new Date(b.from);
  const z = new Date(b.to - 1);
  const sameYear = a.getFullYear() === z.getFullYear();
  const f = (d: Date, year: boolean) => d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: year ? 'numeric' : undefined });
  if (dateKey(a) === dateKey(z)) return f(a, true);
  return `${f(a, !sameYear)} – ${f(z, true)}`;
}
