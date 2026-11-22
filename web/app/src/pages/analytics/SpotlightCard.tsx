// Calls in the last 7, 30 or 90 days, the change against the days before,
// and a bar per day (per week for 90 days) you can point at or step through
// with the arrow keys.
//
// Adapted from the MIT-licensed component code of "Illos Stats Card" by
// navedux on 21st.dev (https://21st.dev/r/navedux/illos-stats-card): the
// range switch, the change maths and the steppable radio-group bars. The
// Illos illustration (separately licensed) is not used.

import { ArrowDownRight, ArrowUpRight } from '@phosphor-icons/react';
import { useId, useState } from 'react';
import { Segmented, cn } from '../../components/ui';
import { count } from '../../lib/format';

export type SpotRange = '7d' | '30d' | '90d';
const RANGES: { id: SpotRange; label: string; days: number; name: string }[] = [
  { id: '7d', label: '7d', days: 7, name: '7 days' },
  { id: '30d', label: '30d', days: 30, name: '30 days' },
  { id: '90d', label: '90d', days: 90, name: '90 days' },
];

/** The tallest bar's share of the plot, leaving room for the value tag. */
const TALL = 72;

export interface SpotBar {
  value: number;
  start: string;
  end: string;
}

/** Bars and the change for a range: one per day, or 13 weekly bars for 90 days. */
export function spotlight(daily: { date: string; value: number }[], days: number): { bars: SpotBar[]; total: number; change: number | null } {
  const series = daily.map((d) => d.value);
  const dates = daily.map((d) => d.date);
  const shown = series.slice(-days);
  const total = shown.reduce((a, b) => a + b, 0);
  const before = series.slice(-days * 2, -days);
  const prevTotal = before.reduce((a, b) => a + b, 0);
  const change = before.length === days && prevTotal > 0 ? total / prevTotal - 1 : null;
  if (days === 90) {
    const n = series.length;
    const bars = Array.from({ length: 13 }, (_, w) => {
      const lo = Math.max(0, n - 91 + w * 7);
      const hi = Math.max(0, n - 91 + w * 7 + 7);
      return { value: series.slice(lo, hi).reduce((a, b) => a + b, 0), start: dates[lo] ?? '', end: dates[Math.max(lo, hi - 1)] ?? '' };
    });
    return { bars, total, change };
  }
  const offset = series.length - shown.length;
  return { bars: shown.map((value, i) => ({ value, start: dates[offset + i], end: dates[offset + i] })), total, change };
}

const fmtDay = (key: string, o: Intl.DateTimeFormatOptions) => {
  if (!key) return '';
  const [y, m, d] = key.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1, d)).toLocaleDateString(undefined, { ...o, timeZone: 'UTC' });
};

export function SpotlightCard({ daily, label = 'Calls' }: { daily: { date: string; value: number }[]; label?: string }) {
  const uid = useId();
  const [range, setRange] = useState<SpotRange>('30d');
  const [active, setActive] = useState<number | null>(null);
  const { days, name } = RANGES.find((r) => r.id === range)!;
  const weekly = days === 90;
  const { bars, total, change } = spotlight(daily, days);
  const max = Math.max(1, ...bars.map((b) => b.value));
  const picked = Math.min(active ?? bars.length - 1, bars.length - 1);
  const when = (b: SpotBar) => (weekly ? `${fmtDay(b.start, { day: 'numeric', month: 'short' })} to ${fmtDay(b.end, { day: 'numeric', month: 'short' })}` : fmtDay(b.start, { weekday: 'short', day: 'numeric', month: 'short' }));
  const up = change !== null && change >= 0;
  if (!bars.length) return null;
  return (
    <div className="flex h-full min-w-0 flex-col gap-4">
      <div className="flex items-center justify-between gap-3">
        <h3 id={`${uid}-label`} className="text-[13px] font-medium text-ink-2">
          {label}, last {name}
        </h3>
        <Segmented
          size="sm"
          label="Spotlight range"
          value={range}
          onChange={(r) => {
            setRange(r);
            setActive(null);
          }}
          options={RANGES.map((r) => ({ value: r.id, label: r.label, hint: `Last ${r.name}` }))}
        />
      </div>
      <div>
        <p className="font-display text-4xl font-light leading-none tracking-tight text-ink tabular">{count(total)}</p>
        <p className="mt-1.5 flex flex-wrap items-center gap-x-2 text-xs text-muted">
          {change !== null && (
            <span className={cn('inline-flex items-center gap-0.5 font-medium tabular', up ? 'text-ink-2' : 'text-ink-2')}>
              {up ? <ArrowUpRight size={13} weight="bold" aria-hidden /> : <ArrowDownRight size={13} weight="bold" aria-hidden />}
              {up ? '+' : '−'}
              {Math.abs(change * 100).toFixed(1)}%
            </span>
          )}
          <span>{change !== null ? `vs the ${name} before` : `in the last ${name}`}</span>
        </p>
      </div>
      <div className="mt-auto flex flex-col gap-1.5">
        <div role="radiogroup" aria-label={`${label} per ${weekly ? 'week' : 'day'}`} className="relative flex h-36 items-end rounded-md has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-[var(--focus)] sm:gap-0.5">
          {bars.map((b, i) => (
            <label key={`${range}-${i}`} className="relative flex h-full min-w-0 flex-1 cursor-pointer items-end justify-center overflow-clip" onPointerEnter={() => setActive(i)}>
              <input type="radio" name={`${uid}-bar`} className="sr-only" checked={picked === i} aria-label={`${when(b)}: ${count(b.value)} ${label.toLowerCase()}`} onChange={() => setActive(i)} />
              <span
                className={cn('h-full transition-[translate,background-color] duration-300 motion-reduce:transition-none', bars.length > 13 ? 'w-[68%] rounded-[3px]' : 'w-[56%] rounded-[5px]', picked === i ? 'bg-accent' : 'bg-surface-3')}
                style={{ translate: `0 ${100 - (b.value / max) * TALL}%` }}
              />
            </label>
          ))}
          <div
            aria-hidden
            className="pointer-events-none absolute flex flex-col whitespace-nowrap rounded-lg border border-hairline bg-surface px-2 py-1 shadow-sm"
            style={{ left: `${((picked + 0.5) / bars.length) * 100}%`, bottom: `calc(${TALL}% + 8px)`, translate: `-${((picked + 0.5) / bars.length) * 100}% 0` }}
          >
            <span className="text-sm font-medium text-ink tabular">{count(bars[picked].value)}</span>
            <span className="text-[11px] text-muted">{when(bars[picked])}</span>
          </div>
        </div>
        <div aria-hidden className="flex text-[11px] text-muted tabular">
          {days === 7 ? (
            bars.map((b, i) => (
              <span key={i} className="flex-1 text-center">
                {fmtDay(b.start, { weekday: 'narrow' })}
              </span>
            ))
          ) : (
            <>
              <span>{fmtDay(bars[0].start, { day: 'numeric', month: 'short' })}</span>
              <span className="ml-auto">{weekly ? 'This week' : 'Today'}</span>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
