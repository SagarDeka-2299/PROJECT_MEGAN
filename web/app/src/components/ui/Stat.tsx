import { ArrowDownRight, ArrowUpRight, Minus } from '@phosphor-icons/react';
import type { ReactNode } from 'react';
import { cn } from './cn';
import { Sparkline } from './Sparkline';

/**
 * A KPI tile: a label, a big value, the change against the previous period
 * (green when it moved the good way: `better` says which way that is), and
 * an optional sparkline.
 */
export function Stat({ label, value, unit, change, better = 'up', trend, hint, icon, className }: { label: string; value: ReactNode; unit?: string; change?: number | null; better?: 'up' | 'down' | 'none'; trend?: (number | null)[]; hint?: string; icon?: ReactNode; className?: string }) {
  const has = change !== null && change !== undefined && Number.isFinite(change);
  const up = has && (change as number) > 0.0005;
  const down = has && (change as number) < -0.0005;
  const good = better === 'none' ? null : better === 'up' ? up : down;
  const bad = better === 'none' ? null : better === 'up' ? down : up;
  const Arrow = up ? ArrowUpRight : down ? ArrowDownRight : Minus;
  return (
    <div className={cn('flex min-w-0 flex-col gap-2 rounded-[var(--radius)] border border-hairline bg-surface p-4', className)} title={hint}>
      <div className="flex items-center gap-1.5 text-xs font-medium text-muted">
        {icon}
        <span className="truncate">{label}</span>
      </div>
      <div className="flex items-end justify-between gap-2">
        <div className="min-w-0">
          <span className="font-display text-[28px] font-light leading-none tracking-tight text-ink tabular">{value}</span>
          {unit && <span className="ml-1 text-sm text-muted">{unit}</span>}
        </div>
        {trend && <Sparkline values={trend} color={good ? 'var(--success)' : bad ? 'var(--error)' : 'var(--accent)'} />}
      </div>
      {has && (
        <div className={cn('flex items-center gap-1 text-xs font-medium tabular', good ? 'text-success' : bad ? 'text-error' : 'text-muted')}>
          <Arrow size={12} weight="bold" aria-hidden />
          <span>{`${Math.abs((change as number) * 100).toFixed(Math.abs(change as number) < 0.1 ? 1 : 0)}%`}</span>
          <span className="font-normal text-muted">vs previous</span>
        </div>
      )}
    </div>
  );
}
