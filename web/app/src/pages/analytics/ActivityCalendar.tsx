// A year of daily calls: every day a square in a calendar that rearranges
// into weekday rows and month columns, with totals and streaks.
//
// Adapted from the "Activity Heatmap Calendar" by dhxwhy on 21st.dev
// (https://21st.dev/r/dhxwhy/activity-heatmap, MIT licence): same idea and
// layout maths (calendar → weekday ranks → month stacks, streaks, levels by
// colour-mix), rewritten for VESPER's tokens and components, Monday-first
// weeks, our Segmented control, and a table alternative.

import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Segmented } from '../../components/ui';
import { DataTable } from '../../features/insight/chart';
import { count } from '../../lib/format';
import { HEAT_MIX } from './shape';

export type CalendarView = 'calendar' | 'weekdays' | 'months';

interface Cell {
  date: string;
  value: number;
  /** 0 = Monday. */
  day: number;
  week: number;
  month: string;
}

const WEEKDAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const LEFT = 34;
const TOP = 18;
const MONTHS_HEIGHT = 230;

function parseKey(key: string) {
  const [y, m, d] = key.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1, d));
}

/** Cells for the given days (ordered, one per date), placed in Monday-first weeks. */
export function buildCells(data: { date: string; value: number }[]): Cell[] {
  if (!data.length) return [];
  const sorted = [...data].sort((a, b) => a.date.localeCompare(b.date));
  const first = parseKey(sorted[0].date);
  const offset = (first.getUTCDay() + 6) % 7;
  return sorted.map((d) => {
    const t = parseKey(d.date);
    const index = Math.round((t.getTime() - first.getTime()) / 86_400_000);
    return { date: d.date, value: Math.max(0, d.value || 0), day: (t.getUTCDay() + 6) % 7, week: Math.floor((index + offset) / 7), month: d.date.slice(0, 7) };
  });
}

/** The latest weeks that fit `width` with squares of at least 8 px (a narrow screen shows fewer weeks, not specks). */
export function fitWeeks(cells: Cell[], width: number): Cell[] {
  const weeks = (cells.at(-1)?.week ?? 0) + 1;
  const capacity = Math.max(4, Math.floor((width - LEFT - 4) / 10));
  if (weeks <= capacity) return cells;
  const first = weeks - capacity;
  return cells.filter((c) => c.week >= first).map((c) => ({ ...c, week: c.week - first }));
}

/** Total, active days, longest and current streak (days in a row with activity). */
export function streaks(cells: { value: number }[]) {
  let total = 0;
  let active = 0;
  let longest = 0;
  let current = 0;
  for (const c of cells) {
    total += c.value;
    if (c.value > 0) {
      active += 1;
      current += 1;
      longest = Math.max(longest, current);
    } else current = 0;
  }
  return { total, active, longest, current };
}

function layout(cells: Cell[], width: number) {
  const usable = Math.max(7 * 8, width - LEFT - 4);
  const weeks = (cells.at(-1)?.week ?? 0) + 1;
  const weekdays = Array.from({ length: 7 }, () => [] as Cell[]);
  const months: { key: string; label: string; cells: Cell[] }[] = [];
  for (const c of cells) {
    let m = months.find((x) => x.key === c.month);
    if (!m) {
      m = { key: c.month, label: MONTHS[Number(c.month.slice(5, 7)) - 1], cells: [] };
      months.push(m);
    }
    if (c.value > 0) {
      weekdays[c.day].push(c);
      m.cells.push(c);
    }
  }
  const strongest = (a: Cell, b: Cell) => b.value - a.value || a.date.localeCompare(b.date);
  weekdays.forEach((g) => g.sort(strongest));
  months.forEach((m) => m.cells.sort(strongest));
  const maxWeekday = Math.max(1, ...weekdays.map((g) => g.length));
  const maxMonth = Math.max(1, ...months.map((m) => m.cells.length));
  const step = usable / weeks;
  const edge = Math.max(4, Math.min(14, step - Math.max(1, step * 0.18)));
  const weekdayStep = Math.min(edge + 2, (usable - edge) / Math.max(1, maxWeekday - 1));
  const monthStep = Math.min(edge + 1, (MONTHS_HEIGHT - TOP - 24) / maxMonth);
  const monthColumn = usable / Math.max(1, months.length);
  const rowStep = edge + Math.max(2, Math.min(4, step - edge));
  const weekdayRank = new Map(weekdays.flatMap((g) => g.map((c, i) => [c.date, i] as const)));
  const monthRank = new Map(months.flatMap((m, col) => m.cells.map((c, rank) => [c.date, { col, rank }] as const)));
  return { weeks, step, edge, rowStep, weekdays, months, weekdayStep, monthStep, monthColumn, weekdayRank, monthRank, maxWeekday, maxMonth, calendarHeight: TOP + 7 * rowStep + 2 };
}

type Layout = ReturnType<typeof layout>;

/** Month labels over each month's first full week, skipping one too close to the previous label. */
export function monthLabels(cells: Cell[], months: { key: string; label: string }[], step: number) {
  const out: { key: string; label: string; x: number }[] = [];
  for (const m of months) {
    const first = cells.find((c) => c.month === m.key);
    if (!first) continue;
    const x = LEFT + (first.day === 0 ? first.week : first.week + 1) * step;
    if (out.length && x - out[out.length - 1].x < 28) continue;
    out.push({ key: m.key, label: m.label, x });
  }
  return out;
}

function position(c: Cell, view: CalendarView, l: Layout) {
  const cal = { x: LEFT + c.week * l.step, y: TOP + c.day * l.rowStep };
  if (view === 'calendar' || c.value <= 0) return cal;
  if (view === 'weekdays') return { x: LEFT + (l.weekdayRank.get(c.date) ?? 0) * l.weekdayStep, y: cal.y };
  const at = l.monthRank.get(c.date)!;
  return { x: LEFT + (at.col + 0.5) * l.monthColumn - l.edge / 2, y: MONTHS_HEIGHT - 20 - l.edge - at.rank * l.monthStep };
}

const longDate = (key: string) => parseKey(key).toLocaleDateString(undefined, { weekday: 'long', month: 'short', day: 'numeric', year: 'numeric', timeZone: 'UTC' });

/** The calendar (data: one entry per day, oldest first). */
export function ActivityCalendar({ data, unit = 'calls' }: { data: { date: string; value: number }[]; unit?: string }) {
  const [view, setView] = useState<CalendarView>('calendar');
  const [width, setWidth] = useState(0);
  const [focus, setFocus] = useState<string | null>(null);
  const [tip, setTip] = useState<{ cell: Cell; x: number; y: number } | null>(null);
  const host = useRef<HTMLDivElement>(null);
  const plot = useRef<HTMLDivElement>(null);
  const all = useMemo(() => buildCells(data), [data]);
  const cells = useMemo(() => fitWeeks(all, width || 720), [all, width]);
  const l = useMemo(() => layout(cells, width || 720), [cells, width]);
  const st = useMemo(() => streaks(all), [all]);
  const truncated = cells.length < all.length;
  const max = Math.max(1, ...cells.map((c) => c.value));
  const level = (v: number) => (v <= 0 ? 0 : Math.min(4, Math.ceil((v / max) * 4)));

  useEffect(() => {
    const node = host.current;
    if (!node) return;
    const resize = () => setWidth(node.getBoundingClientRect().width);
    resize();
    if (typeof ResizeObserver !== 'function') return;
    const ro = new ResizeObserver(resize);
    ro.observe(node);
    return () => ro.disconnect();
  }, []);

  const height = view === 'months' ? MONTHS_HEIGHT : l.calendarHeight;
  const active = cells.filter((c) => c.value > 0);
  const tabDate = focus && cells.some((c) => c.date === focus) ? focus : (cells.at(-1)?.date ?? null);
  const bestDay = l.weekdays.reduce((best, g, i) => (g.length > (l.weekdays[best]?.length ?? -1) ? i : best), 0);
  const bestMonth = l.months.reduce((best, m, i) => (m.cells.length > (l.months[best]?.cells.length ?? -1) ? i : best), 0);
  const insight = !st.active
    ? 'No calls in the last twelve months.'
    : view === 'weekdays'
      ? `${WEEKDAYS[bestDay]} leads with ${l.weekdays[bestDay].length} days with calls.`
      : view === 'months'
        ? `${l.months[bestMonth].label} leads with ${l.months[bestMonth].cells.length} days with calls.`
        : `${cells.filter((c) => c.value > 0).length} of ${cells.length} days had calls${truncated ? ` (the last ${l.weeks} weeks fit this width)` : ''}.`;

  // Arrow keys move a day (up/down) or a week (left/right) in the calendar.
  const onKey = (e: KeyboardEvent, c: Cell) => {
    const moves: Record<string, number> = { ArrowUp: -1, ArrowDown: 1, ArrowLeft: -7, ArrowRight: 7 };
    let target: Cell | undefined;
    if (e.key in moves) {
      const i = cells.findIndex((x) => x.date === c.date) + moves[e.key];
      target = cells[Math.max(0, Math.min(cells.length - 1, i))];
    } else if (e.key === 'Home') target = cells[0];
    else if (e.key === 'End') target = cells.at(-1);
    else if (e.key === 'Escape') return setTip(null);
    else return;
    e.preventDefault();
    if (!target) return;
    setFocus(target.date);
    (plot.current?.querySelector(`[data-date="${target.date}"]`) as HTMLElement | null)?.focus();
  };

  const show = (c: Cell, el: HTMLElement) => {
    const box = plot.current?.getBoundingClientRect();
    const r = el.getBoundingClientRect();
    if (box) setTip({ cell: c, x: r.left - box.left + r.width / 2, y: r.top - box.top });
  };

  return (
    <div className="min-w-0">
      <dl className="grid grid-cols-2 gap-3 min-[480px]:grid-cols-4">
        {[
          ['Total', `${count(st.total)} ${unit}`],
          ['Days with calls', String(st.active)],
          ['Longest streak', `${st.longest} days`],
          ['Current streak', `${st.current} days`],
        ].map(([k, v]) => (
          <div key={k} className="min-w-0">
            <dt className="text-[11px] text-muted">{k}</dt>
            <dd className="m-0 truncate font-display text-xl font-light leading-7 text-ink tabular">{v}</dd>
          </div>
        ))}
      </dl>
      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-3">
        <Segmented
          size="sm"
          label="Calendar layout"
          value={view}
          onChange={(v) => {
            setTip(null);
            setView(v);
          }}
          options={[
            { value: 'calendar', label: 'Calendar' },
            { value: 'weekdays', label: 'Weekdays' },
            { value: 'months', label: 'Months' },
          ]}
        />
        <p className="text-xs text-muted" aria-live="polite">
          {insight}
        </p>
      </div>
      <div ref={host} className="relative mt-2 w-full min-w-0">
        <div ref={plot} className="relative w-full overflow-hidden transition-[height] duration-300" style={{ height }} role="grid" aria-label={`Calls per day, ${cells[0]?.date ?? ''} to ${cells.at(-1)?.date ?? ''}. ${insight}`} aria-readonly>
          {/* Row labels (weekdays) in calendar and weekday views; month labels on top or below. */}
          {view !== 'months' &&
            WEEKDAYS.map((d, i) => (
              <span key={d} aria-hidden className="absolute left-0 text-[10px] leading-none text-muted" style={{ top: TOP + i * l.rowStep + l.edge / 2 - 5 }}>
                {i % 2 === 0 ? d : ''}
              </span>
            ))}
          {view === 'calendar' &&
            monthLabels(cells, l.months, l.step).map((m) => (
              <span key={m.key} aria-hidden className="absolute top-0 text-[10px] text-muted" style={{ left: Math.min(m.x, (width || 720) - 24) }}>
                {m.label}
              </span>
            ))}
          {view === 'months' &&
            l.months.map((m, i) => (
              <span key={m.key} aria-hidden className="absolute bottom-0 -translate-x-1/2 text-[10px] text-muted" style={{ left: LEFT + (i + 0.5) * l.monthColumn }}>
                {m.label}
              </span>
            ))}
          {view === 'weekdays' &&
            l.weekdays.map((g, i) => (
              <span key={i} aria-hidden className="absolute text-[10px] text-muted tabular" style={{ top: TOP + i * l.rowStep + l.edge / 2 - 6, left: LEFT + g.length * l.weekdayStep + 4 }}>
                {g.length || ''}
              </span>
            ))}
          {cells.map((c) => {
            const p = position(c, view, l);
            const lvl = level(c.value);
            const hidden = view !== 'calendar' && c.value <= 0;
            return (
              <button
                key={c.date}
                type="button"
                data-date={c.date}
                data-level={lvl}
                role="gridcell"
                tabIndex={!hidden && view === 'calendar' && c.date === tabDate ? 0 : -1}
                aria-hidden={hidden || view !== 'calendar' ? true : undefined}
                aria-label={`${longDate(c.date)}: ${c.value} ${unit}`}
                onKeyDown={(e) => onKey(e, c)}
                onFocus={(e) => show(c, e.currentTarget)}
                onBlur={() => setTip(null)}
                onPointerEnter={(e) => show(c, e.currentTarget)}
                onPointerLeave={() => setTip(null)}
                className="absolute left-0 top-0 rounded-[3px] transition-[transform,opacity] duration-500 ease-[cubic-bezier(0.23,1,0.32,1)] focus-visible:outline-2 focus-visible:outline-offset-1"
                style={{
                  width: l.edge,
                  height: l.edge,
                  transform: `translate(${p.x}px, ${p.y}px)`,
                  opacity: hidden ? 0 : 1,
                  pointerEvents: hidden ? 'none' : undefined,
                  background: lvl ? `color-mix(in srgb, var(--accent) ${HEAT_MIX[lvl]}%, var(--surface))` : 'var(--surface-2)',
                }}
              />
            );
          })}
          {tip && (
            <div role="tooltip" className="pointer-events-none absolute z-10 -translate-x-1/2 -translate-y-full whitespace-nowrap rounded-lg border border-hairline bg-surface px-2 py-1 text-xs shadow-md" style={{ left: Math.max(70, Math.min((width || 720) - 70, tip.x)), top: tip.y - 4 }}>
              <span className="font-medium text-ink tabular">
                {tip.cell.value} {unit}
              </span>
              <span className="ml-1.5 text-muted">{longDate(tip.cell.date)}</span>
            </div>
          )}
        </div>
      </div>
      <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-xs text-muted">
        <span className="inline-flex items-center gap-1.5">
          Fewer
          {HEAT_MIX.map((m, i) => (
            <span key={i} className="size-3 rounded-[3px] border border-hairline" style={{ background: i ? `color-mix(in srgb, var(--accent) ${m}%, var(--surface))` : 'var(--surface-2)' }} aria-hidden />
          ))}
          More
        </span>
        <details className="text-xs">
          <summary className="text-muted hover:text-ink">Days as a table</summary>
          <div className="mt-2">
            <DataTable caption="Days with calls" table={{ columns: ['Day', unit[0].toUpperCase() + unit.slice(1)], rows: active.slice(-120).reverse().map((c) => [longDate(c.date), c.value]) }} />
          </div>
        </details>
      </div>
    </div>
  );
}
