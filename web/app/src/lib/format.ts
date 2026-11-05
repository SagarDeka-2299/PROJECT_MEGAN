// Numbers and times in plain words.

/** 75 → "1:15", 3725 → "1:02:05". */
export function clock(totalSeconds: number): string {
  const s = Math.max(0, Math.round(totalSeconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`;
}

/** 840 → "840 ms", 2300 → "2.3 s". */
export function ms(v: number | null | undefined): string {
  if (v === null || v === undefined || Number.isNaN(v)) return '–';
  return v < 1000 ? `${Math.round(v)} ms` : `${(v / 1000).toFixed(v < 10_000 ? 1 : 0)} s`;
}

/** 95 → "1 min 35 s", 30 → "30 s". */
export function duration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) return '–';
  const s = Math.round(seconds);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m} min ${s % 60} s` : `${m} min`;
  return `${Math.floor(m / 60)} h ${m % 60} min`;
}

/** 0.4567 → "46%". */
export function percent(v: number | null | undefined, digits = 0): string {
  if (v === null || v === undefined) return '–';
  return `${(v * 100).toFixed(digits)}%`;
}

/** 1234.5 → "1,235"; 1_500_000 → "1.5M". */
export function count(v: number | null | undefined): string {
  if (v === null || v === undefined) return '–';
  if (Math.abs(v) >= 1_000_000) return `${(v / 1_000_000).toFixed(1)}M`;
  if (Math.abs(v) >= 10_000) return `${(v / 1000).toFixed(1)}k`;
  return Math.round(v).toLocaleString();
}

/** 0.0123 → "$0.012". */
export function usd(v: number | null | undefined): string {
  if (v === null || v === undefined) return '–';
  if (v === 0) return '$0';
  if (v < 0.01) return `$${v.toFixed(4)}`;
  if (v < 1) return `$${v.toFixed(3)}`;
  return `$${v.toFixed(2)}`;
}

/** A mood score (−1..1) in words. */
export function moodWord(v: number | null | undefined): string {
  if (v === null || v === undefined) return 'unknown';
  if (v >= 0.5) return 'very positive';
  if (v >= 0.15) return 'positive';
  if (v > -0.15) return 'neutral';
  if (v > -0.5) return 'negative';
  return 'very negative';
}

/** "+0.42" / "−0.30". */
export function signed(v: number | null | undefined, digits = 2): string {
  if (v === null || v === undefined) return '–';
  const s = v.toFixed(digits);
  return v > 0 ? `+${s}` : s.replace('-', '−');
}

/** A time as "3 min ago", "yesterday", "Nov 3". */
export function ago(when: string | number | Date, now = Date.now()): string {
  const t = typeof when === 'object' ? when.getTime() : new Date(when).getTime();
  const s = Math.round((now - t) / 1000);
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86_400) return `${Math.round(s / 3600)} h ago`;
  if (s < 2 * 86_400) return 'yesterday';
  if (s < 7 * 86_400) return `${Math.round(s / 86_400)} days ago`;
  return new Date(t).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
}

/** The change from `prev` to `now` as a fraction (null when it cannot be told). */
export function change(now: number | null | undefined, prev: number | null | undefined): number | null {
  if (now === null || now === undefined || prev === null || prev === undefined || prev === 0) return null;
  return (now - prev) / Math.abs(prev);
}

/** "inbound" → "Inbound"; "partially_resolved" → "Partially resolved". */
export function words(s: string | null | undefined): string {
  if (!s) return '';
  const t = s.replace(/[_-]+/g, ' ');
  return t.charAt(0).toUpperCase() + t.slice(1);
}

/** Minutes east of UTC for the viewer (what /api/insight/dashboard takes as `tz`). */
export function tzOffsetMinutes(d = new Date()): number {
  return -d.getTimezoneOffset();
}
