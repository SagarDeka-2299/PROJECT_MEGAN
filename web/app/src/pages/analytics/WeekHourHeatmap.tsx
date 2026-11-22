// When people call: weekday × hour of the day, by calls or minutes, in the
// viewer's time zone. Four intensity steps of the accent; every cell has a
// tooltip, and the table view lists the same numbers.

import { CalendarDots } from '@phosphor-icons/react';
import { useState } from 'react';
import { Segmented } from '../../components/ui';
import { ChartCard } from '../../features/insight/chart';
import { count } from '../../lib/format';
import { HEAT_MIX, heatLevel, heatmapSummary, hourSpan, WEEKDAY_NAMES } from './shape';

export function WeekHourHeatmap({ heatmap, tzLabel }: { heatmap: { calls: number[][]; minutes: number[][] }; tzLabel: string }) {
  const [metric, setMetric] = useState<'calls' | 'minutes'>('calls');
  const grid = metric === 'calls' ? heatmap.calls : heatmap.minutes;
  const max = Math.max(0, ...grid.flat());
  const s = heatmapSummary(grid);
  const unit = metric === 'calls' ? 'calls' : 'minutes';
  const fmt = (v: number) => (metric === 'calls' ? String(v) : count(Math.round(v)));
  const summary = s.slot
    ? `${fmt(s.total)} ${unit} in total. Busiest slot: ${s.slot.weekday} ${hourSpan(s.slot.hour)} with ${fmt(s.slot.value)} ${unit}; busiest day ${s.weekday}, busiest hour ${hourSpan(s.hour ?? 0)}.`
    : 'No calls in this period.';
  return (
    <ChartCard
      title="When people call"
      subtitle={`Weekday × hour of the day (${tzLabel})`}
      icon={<CalendarDots size={15} />}
      summary={summary}
      height={7 * 22 + 26}
      actions={
        <Segmented
          size="sm"
          label="Heatmap measure"
          value={metric}
          onChange={setMetric}
          options={[
            { value: 'calls', label: 'Calls' },
            { value: 'minutes', label: 'Minutes' },
          ]}
        />
      }
      table={{ columns: ['Day', ...Array.from({ length: 24 }, (_, h) => `${h}h`)], rows: grid.map((row, d) => [WEEKDAY_NAMES[d], ...row.map((v) => fmt(v))]) }}
      empty={s.total === 0 ? 'No calls in this period.' : undefined}
      legend={
        <span className="inline-flex items-center gap-1.5">
          Fewer
          {HEAT_MIX.map((m, i) => (
            <span key={i} className="size-3 rounded-[3px] border border-hairline" style={{ background: i ? `color-mix(in srgb, var(--accent) ${m}%, var(--surface))` : 'var(--surface-2)' }} aria-hidden />
          ))}
          More · darkest = {fmt(max)} {unit}
        </span>
      }
    >
      <div className="grid h-full grid-cols-[2.25rem_minmax(0,1fr)] gap-x-1.5" aria-hidden>
        <div className="grid grid-cols-1 grid-rows-7 gap-[3px] pb-[22px] text-[11px] text-muted">
          {WEEKDAY_NAMES.map((d) => (
            <span key={d} className="flex items-center">
              {d}
            </span>
          ))}
        </div>
        <div className="flex min-w-0 flex-col">
          <div className="grid flex-1 grid-cols-24 grid-rows-7 gap-[3px]" style={{ gridTemplateColumns: 'repeat(24, minmax(0, 1fr))' }}>
            {grid.map((row, d) =>
              row.map((v, h) => {
                const lvl = heatLevel(v, max);
                return (
                  <span
                    key={`${d}-${h}`}
                    data-level={lvl}
                    title={`${WEEKDAY_NAMES[d]} ${hourSpan(h)}: ${fmt(v)} ${unit}`}
                    className="min-h-0 rounded-[3px] transition-colors hover:outline hover:outline-1 hover:outline-ink-2"
                    style={{ background: lvl ? `color-mix(in srgb, var(--accent) ${HEAT_MIX[lvl]}%, var(--surface))` : 'var(--surface-2)' }}
                  />
                );
              }),
            )}
          </div>
          <div className="grid grid-cols-1 h-[22px] items-end text-[10px] text-muted tabular" style={{ gridTemplateColumns: 'repeat(24, minmax(0, 1fr))' }}>
            {Array.from({ length: 24 }, (_, h) => (
              <span key={h} className="text-center">
                {h % 3 === 0 ? h : ''}
              </span>
            ))}
          </div>
        </div>
      </div>
    </ChartCard>
  );
}
