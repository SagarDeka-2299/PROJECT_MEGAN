// What every chart in the insight views shares: a card with a title, a
// one-line summary for screen readers (the figure's aria-label), a "Table"
// switch showing the same numbers as text, and the theme's colours read
// from CSS variables (re-read when light/dark changes).

import { Table as TableIcon, ChartBar } from '@phosphor-icons/react';
import { useMemo, useState, type ReactNode } from 'react';
import { Card, CardBody, CardHeader, IconButton, cn } from '../../components/ui';
import { axisColors, chartColors, emotionColor, EMOTIONS } from '../../components/charts/palette';
import { cssVar } from '../../lib/theme';
import { useIsDark, useReducedMotion } from './hooks';

export interface ChartTheme {
  dark: boolean;
  /** Animate (false when the viewer prefers reduced motion). */
  animate: boolean;
  series: string[];
  grid: string;
  text: string;
  ink: string;
  surface: string;
  accent: string;
  success: string;
  warn: string;
  error: string;
  muted: string;
  emotion: Record<string, string>;
}

/** The chart colours for the current theme. */
export function useChartTheme(): ChartTheme {
  const dark = useIsDark();
  const reduced = useReducedMotion();
  return useMemo(() => {
    const a = axisColors();
    const emotion: Record<string, string> = {};
    for (const e of EMOTIONS) emotion[e] = emotionColor(e);
    return {
      dark,
      animate: !reduced,
      series: chartColors(),
      grid: a.grid,
      text: a.text,
      ink: a.ink,
      surface: a.surface,
      accent: cssVar('--accent'),
      success: cssVar('--success'),
      warn: cssVar('--warn'),
      error: cssVar('--error'),
      muted: cssVar('--muted'),
      emotion,
    };
  }, [dark, reduced]);
}

/** Recharts props for axes and tooltips in the theme. */
export function axisProps(t: ChartTheme) {
  return {
    stroke: t.grid,
    tick: { fill: t.text, fontSize: 11 },
    tickLine: false,
  } as const;
}

export function tooltipProps(t: ChartTheme) {
  return {
    contentStyle: { background: t.surface, border: `1px solid ${t.grid}`, borderRadius: 10, fontSize: 12, color: t.ink, boxShadow: '0 6px 18px -8px rgba(0,0,0,.25)' },
    labelStyle: { color: t.ink, fontWeight: 600, marginBottom: 2 },
    itemStyle: { color: t.ink, padding: 0 },
    cursor: { fill: t.dark ? 'rgba(255,255,255,0.05)' : 'rgba(0,0,0,0.04)', stroke: t.grid },
  } as const;
}

/** An axis title (Recharts `label` prop). */
export function axisLabel(text: string, t: ChartTheme, side: 'left' | 'right' | 'bottom' = 'left') {
  if (side === 'bottom') return { value: text, position: 'insideBottom' as const, offset: -2, fill: t.text, fontSize: 11 };
  return { value: text, angle: side === 'left' ? -90 : 90, position: side === 'left' ? ('insideLeft' as const) : ('insideRight' as const), fill: t.text, fontSize: 11, style: { textAnchor: 'middle' as const } };
}

export interface TableSpec {
  columns: string[];
  rows: (string | number)[][];
}

/** The numbers behind a chart, as a compact table. */
export function DataTable({ table, caption }: { table: TableSpec; caption: string }) {
  return (
    <div className="max-h-72 overflow-auto rounded-xl border border-hairline">
      <table className="w-full text-left text-xs tabular">
        <caption className="sr-only">{caption}</caption>
        <thead className="sticky top-0 bg-surface-2 text-muted">
          <tr>
            {table.columns.map((c) => (
              <th key={c} scope="col" className="px-2.5 py-1.5 font-medium">
                {c}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {table.rows.map((r, i) => (
            <tr key={i} className="border-t border-hairline">
              {r.map((v, j) => (
                <td key={j} className={cn('px-2.5 py-1.5', j === 0 ? 'text-ink-2' : 'text-body')}>
                  {v}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/**
 * A chart in a card: title, subtitle, a summary read to screen readers, the
 * chart (or its table), optional legend/actions.
 */
export function ChartCard({
  title,
  subtitle,
  icon,
  summary,
  table,
  actions,
  legend,
  height = 220,
  className,
  empty,
  children,
}: {
  title: string;
  subtitle?: ReactNode;
  icon?: ReactNode;
  /** One or two sentences saying what the chart shows (the figure's aria-label). */
  summary: string;
  table?: TableSpec;
  actions?: ReactNode;
  legend?: ReactNode;
  height?: number;
  className?: string;
  /** Shown instead of the chart when there is nothing to draw. */
  empty?: ReactNode;
  children: ReactNode;
}) {
  const [asTable, setAsTable] = useState(false);
  return (
    <Card className={cn('flex min-w-0 flex-col', className)}>
      <CardHeader
        icon={icon}
        title={title}
        subtitle={subtitle}
        actions={
          <>
            {actions}
            {table && !empty && (
              <IconButton
                size="sm"
                label={asTable ? `Show ${title} as a chart` : `Show ${title} as a table`}
                icon={asTable ? <ChartBar size={15} /> : <TableIcon size={15} />}
                active={asTable}
                onClick={() => setAsTable((v) => !v)}
              />
            )}
          </>
        }
      />
      <CardBody className="flex min-w-0 flex-1 flex-col gap-2">
        {empty ? (
          <div className="grid grid-cols-1 place-items-center text-center text-sm text-muted" style={{ minHeight: height }}>
            {empty}
          </div>
        ) : asTable && table ? (
          <DataTable table={table} caption={`${title}: ${summary}`} />
        ) : (
          <figure role="img" aria-label={`${title}. ${summary}`} className="m-0 min-w-0" style={{ height }}>
            {children}
          </figure>
        )}
        {legend && !asTable && !empty && <div className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted">{legend}</div>}
      </CardBody>
    </Card>
  );
}

/** A legend entry: a swatch (solid, dashed or a dot) and its name. */
export function LegendItem({ color, label, dashed, dot }: { color: string; label: string; dashed?: boolean; dot?: boolean }) {
  return (
    <span className="inline-flex items-center gap-1.5">
      {dot ? (
        <span className="size-2 rounded-full" style={{ background: color }} aria-hidden />
      ) : (
        <svg width="16" height="6" aria-hidden>
          <line x1="0" y1="3" x2="16" y2="3" stroke={color} strokeWidth="2.5" strokeDasharray={dashed ? '4 3' : undefined} strokeLinecap="round" />
        </svg>
      )}
      {label}
    </span>
  );
}

/** A horizontal bar row: label, a bar of `value / max`, the value text. */
export function BarRow({ label, value, max, text, color, title, onClick, active }: { label: ReactNode; value: number; max: number; text: string; color?: string; title?: string; onClick?: () => void; active?: boolean }) {
  const pct = max > 0 ? Math.max(value > 0 ? 2 : 0, (value / max) * 100) : 0;
  const body = (
    <>
      <span className="min-w-0 truncate text-left text-[13px] text-ink-2">{label}</span>
      <span className="relative h-2 min-w-0 overflow-hidden rounded-full bg-surface-2" aria-hidden>
        <span className="absolute inset-y-0 left-0 rounded-full" style={{ width: `${pct}%`, background: color ?? 'var(--accent)' }} />
      </span>
      <span className="whitespace-nowrap text-right text-xs text-muted tabular">{text}</span>
    </>
  );
  const cls = 'grid grid-cols-[minmax(0,8.5rem)_minmax(0,1fr)_5.75rem] items-center gap-3 rounded-lg px-1.5 py-1';
  if (onClick)
    return (
      <button type="button" onClick={onClick} title={title} aria-pressed={active} className={cn(cls, 'w-full hover:bg-surface-2', active && 'bg-accent-soft')}>
        {body}
      </button>
    );
  return (
    <div className={cls} title={title}>
      {body}
    </div>
  );
}
