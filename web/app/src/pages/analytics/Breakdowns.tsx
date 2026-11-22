// How calls are spread: quality and answer-delay histograms, channels,
// outcomes, top topics and issues (a click filters the recent calls).

import { Broadcast, ChartBar, Flag, Hash, Timer, WarningCircle } from '@phosphor-icons/react';
import { Bar, BarChart, CartesianGrid, Cell, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { axisLabel, axisProps, BarRow, ChartCard, LegendItem, tooltipProps, useChartTheme } from '../../features/insight/chart';
import type { Dashboard } from '../../lib/api';
import { count, percent, words } from '../../lib/format';
import { channelRows, latencyBins, OUTCOME_COLOR, outcomeRows, qualityBins } from './shape';

export function Histograms({ d }: { d: Dashboard }) {
  const t = useChartTheme();
  const tip = tooltipProps(t);
  const q = qualityBins(d.quality_histogram);
  const l = latencyBins(d.latency_histogram);
  const qTotal = q.reduce((a, b) => a + b.value, 0);
  const lTotal = l.reduce((a, b) => a + b.value, 0);
  const qColor = (mid: number) => (mid < 45 ? t.error : mid < 65 ? t.warn : t.success);
  return (
    <>
      <ChartCard
        title="Quality spread"
        subtitle="Calls by measured quality (0–100)"
        icon={<ChartBar size={15} />}
        summary={`${count(q.filter((b) => b.mid < 45).reduce((a, b) => a + b.value, 0))} calls scored below 45, ${count(q.filter((b) => b.mid >= 65).reduce((a, b) => a + b.value, 0))} scored 65 or more, of ${count(qTotal)}.`}
        table={{ columns: ['Quality', 'Calls'], rows: q.map((b) => [b.label, b.value]) }}
        legend={
          <>
            <LegendItem color={t.error} label="Poor (< 45)" dot />
            <LegendItem color={t.warn} label="Fair (45–65)" dot />
            <LegendItem color={t.success} label="Good (65+)" dot />
          </>
        }
        empty={qTotal ? undefined : 'No calls in this period.'}
      >
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={q} margin={{ top: 8, right: 8, bottom: 14, left: 0 }}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="label" {...axisProps(t)} interval={0} tick={{ fill: t.text, fontSize: 10 }} height={30} label={axisLabel('Measured quality', t, 'bottom')} />
            <YAxis {...axisProps(t)} allowDecimals={false} width={52} label={axisLabel('Calls', t)} />
            <Tooltip {...tip} formatter={(v) => [count(v as number), 'Calls']} />
            <Bar dataKey="value" name="Calls" radius={[3, 3, 0, 0]} isAnimationActive={t.animate}>
              {q.map((b) => (
                <Cell key={b.label} fill={qColor(b.mid)} />
              ))}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>
      <ChartCard
        title="Answer delay spread"
        subtitle="Calls by their median answer delay (half-second bins)"
        icon={<Timer size={15} />}
        summary={`${count(l.filter((b) => !b.slow).reduce((a, b) => a + b.value, 0))} of ${count(lTotal)} calls answered in under 2 seconds at the median.`}
        table={{ columns: ['Median delay', 'Calls'], rows: l.map((b) => [b.label, b.value]) }}
        legend={
          <>
            <LegendItem color={t.series[0]} label="Under 2 s" dot />
            <LegendItem color={t.series[3]} label="2 s or slower" dot />
          </>
        }
        empty={lTotal ? undefined : 'No answered turns in this period.'}
      >
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={l} margin={{ top: 8, right: 8, bottom: 14, left: 0 }}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="label" {...axisProps(t)} interval="preserveStartEnd" tick={{ fill: t.text, fontSize: 10 }} height={30} label={axisLabel('Median answer delay', t, 'bottom')} />
            <YAxis {...axisProps(t)} allowDecimals={false} width={52} label={axisLabel('Calls', t)} />
            <Tooltip {...tip} formatter={(v) => [count(v as number), 'Calls']} />
            <Bar dataKey="value" name="Calls" radius={[3, 3, 0, 0]} isAnimationActive={t.animate}>
              {l.map((b) => (
                <Cell key={b.label} fill={b.slow ? t.series[3] : t.series[0]} />
              ))}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>
    </>
  );
}

export function ChannelsOutcomes({ d }: { d: Dashboard }) {
  const ch = channelRows(d.channels);
  const out = outcomeRows(d.outcomes);
  const chMax = Math.max(1, ...ch.map((c) => c.count));
  const outMax = Math.max(1, ...out.map((c) => c.count));
  const t = useChartTheme();
  return (
    <>
      <ChartCard
        title="Channels"
        subtitle="How callers reached VESPER"
        icon={<Broadcast size={15} />}
        summary={ch.map((c) => `${c.label}: ${c.count} (${percent(c.share)})`).join('; ') || 'No calls.'}
        table={{ columns: ['Channel', 'Calls', 'Share'], rows: ch.map((c) => [c.label, c.count, percent(c.share, 1)]) }}
        height={Math.max(120, ch.length * 30)}
        empty={ch.length ? undefined : 'No calls in this period.'}
      >
        <div className="grid grid-cols-1 gap-0.5">
          {ch.map((c, i) => (
            <BarRow key={c.key} label={c.label} value={c.count} max={chMax} color={t.series[i % 8]} text={`${count(c.count)} · ${percent(c.share)}`} />
          ))}
        </div>
      </ChartCard>
      <ChartCard
        title="Outcomes"
        subtitle="What the analysis says each call ended with"
        icon={<Flag size={15} />}
        summary={out.map((c) => `${c.label}: ${c.count} (${percent(c.share)})`).join('; ') || 'No calls.'}
        table={{ columns: ['Outcome', 'Calls', 'Share'], rows: out.map((c) => [c.label, c.count, percent(c.share, 1)]) }}
        height={Math.max(120, out.length * 30)}
        empty={out.length ? undefined : 'No calls in this period.'}
      >
        <div className="grid grid-cols-1 gap-0.5">
          {out.map((c) => (
            <BarRow key={c.key} label={c.label} value={c.count} max={outMax} color={OUTCOME_COLOR[c.key] ?? 'var(--muted)'} text={`${count(c.count)} · ${percent(c.share)}`} />
          ))}
        </div>
      </ChartCard>
    </>
  );
}

export function TopicsIssues({ d, filter, onFilter }: { d: Dashboard; filter: string | null; onFilter: (f: string | null) => void }) {
  const tMax = Math.max(1, ...d.topics.map(([, n]) => n));
  const iMax = Math.max(1, ...d.issues.map(([, n]) => n));
  return (
    <>
      <ChartCard
        title="Top topics"
        subtitle="What callers talked about · pick one to filter the recent calls"
        icon={<Hash size={15} />}
        summary={d.topics.slice(0, 5).map(([k, n]) => `${k} (${n})`).join(', ') || 'No topics yet.'}
        table={{ columns: ['Topic', 'Calls'], rows: d.topics.map(([k, n]) => [k, n]) }}
        height={Math.max(120, d.topics.length * 30)}
        empty={d.topics.length ? undefined : 'No topics yet.'}
      >
        <div className="grid grid-cols-1 gap-0.5">
          {d.topics.map(([k, n]) => (
            <BarRow key={k} label={words(k)} value={n} max={tMax} color="var(--chart-2)" text={count(n)} onClick={() => onFilter(filter === k ? null : k)} active={filter === k} title={`Show recent calls about ${k}`} />
          ))}
        </div>
      </ChartCard>
      <ChartCard
        title="Top issues"
        subtitle="Problems the analysis found, with an example"
        icon={<WarningCircle size={15} />}
        summary={d.issues.slice(0, 5).map(([k, n]) => `${words(k)} (${n})`).join(', ') || 'No issues found.'}
        table={{ columns: ['Issue', 'Calls', 'Example'], rows: d.issues.map(([k, n, ex]) => [words(k), n, ex]) }}
        height={Math.max(120, d.issues.length * 48)}
        empty={d.issues.length ? undefined : 'No issues found. Nice.'}
      >
        <ul className="grid grid-cols-1 gap-1">
          {d.issues.map(([k, n, ex]) => (
            <li key={k} className="rounded-lg px-1.5 py-1">
              <BarRow label={words(k)} value={n} max={iMax} color="var(--chart-4)" text={count(n)} />
              {ex && <p className="truncate pl-1.5 text-xs text-muted" title={ex}>“{ex}”</p>}
            </li>
          ))}
        </ul>
      </ChartCard>
    </>
  );
}
