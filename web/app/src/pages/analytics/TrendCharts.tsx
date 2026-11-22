// Trends over the period, one point per bucket (hour/day/week/month):
// volume, quality, sentiment, answer delay, interruptions and errors,
// resolution, cost. Empty buckets stay on the axis (zero bars, gaps in lines).

import { Clock, CurrencyDollar, Gauge, Smiley, Target, Warning, PhoneCall } from '@phosphor-icons/react';
import { Bar, CartesianGrid, ComposedChart, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { axisLabel, axisProps, ChartCard, LegendItem, tooltipProps, useChartTheme, type ChartTheme } from '../../features/insight/chart';
import { count, ms, signed, usd } from '../../lib/format';
import type { Bucket } from './range';
import { meanOf, peakOf, type TrendRow } from './shape';

const PER: Record<Bucket, string> = { hour: 'hour', day: 'day', week: 'week', month: 'month' };
const BY: Record<Bucket, string> = { hour: 'Hour by hour', day: 'Day by day', week: 'Week by week', month: 'Month by month' };

const fix = (v: number | null | undefined, d = 1) => (v === null || v === undefined ? '–' : v.toFixed(d));

function xAxis(t: ChartTheme, rows: TrendRow[]) {
  return <XAxis dataKey="tick" {...axisProps(t)} minTickGap={18} interval="preserveStartEnd" height={22} tickMargin={4} aria-hidden={rows.length === 0} />;
}

function commonChart(rows: TrendRow[]) {
  return { data: rows, margin: { top: 8, right: 8, bottom: 0, left: 0 } };
}

/** The full bucket label in tooltips ("Tue Nov 4", "Week of Nov 3"). */
const labelOf = (_: unknown, payload: readonly any[] | undefined) => (payload && payload[0]?.payload?.label) ?? '';

export function TrendCharts({ rows, bucket }: { rows: TrendRow[]; bucket: Bucket }) {
  const t = useChartTheme();
  const c = t.series;
  const per = PER[bucket];
  const anim = t.animate;
  const tip = tooltipProps(t);
  const totalCalls = rows.reduce((a, r) => a + r.calls, 0);
  const totalMinutes = rows.reduce((a, r) => a + r.minutes, 0);
  const peakCalls = peakOf(rows, (r) => r.calls);
  const empty = totalCalls === 0 ? 'No calls in this period.' : undefined;

  return (
    <div className="grid grid-cols-1 gap-3 lg:grid-cols-2 2xl:grid-cols-3">
      <ChartCard
        title="Calls and talk minutes"
        subtitle={`${BY[bucket]}: calls (bars) and minutes on calls (line)`}
        icon={<PhoneCall size={15} />}
        summary={`${count(totalCalls)} calls and ${count(Math.round(totalMinutes))} minutes over ${rows.length} ${per}s${peakCalls && peakCalls.value ? `; the busiest ${per} was ${peakCalls.label} with ${peakCalls.value} calls` : ''}.`}
        table={{ columns: [cap(per), 'Calls', 'Minutes', 'Average call'], rows: rows.map((r) => [r.label, r.calls, r.minutes, r.avg_duration_s === null ? '–' : `${Math.round(r.avg_duration_s)} s`]) }}
        legend={
          <>
            <LegendItem color={c[0]} label="Calls" dot />
            <LegendItem color={c[3]} label="Minutes" />
          </>
        }
        empty={empty}
      >
        <ResponsiveContainer width="100%" height="100%">
          <ComposedChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis yAxisId="calls" {...axisProps(t)} allowDecimals={false} width={52} label={axisLabel('Calls', t)} />
            <YAxis yAxisId="min" orientation="right" {...axisProps(t)} width={58} label={axisLabel('Minutes', t, 'right')} />
            <Tooltip {...tip} labelFormatter={labelOf} />
            <Bar yAxisId="calls" dataKey="calls" name="Calls" fill={c[0]} radius={[3, 3, 0, 0]} maxBarSize={28} isAnimationActive={anim} />
            <Line yAxisId="min" dataKey="minutes" name="Minutes" stroke={c[3]} strokeWidth={2} dot={false} isAnimationActive={anim} />
          </ComposedChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Call quality"
        subtitle="Measured from the call (solid) vs judged by the analysis model (dashed), 0–100"
        icon={<Gauge size={15} />}
        summary={`Measured quality averaged ${fix(meanOf(rows, (r) => r.quality), 0)} and judged quality ${fix(meanOf(rows, (r) => r.judged_quality), 0)} out of 100 across the ${per}s with calls.`}
        table={{ columns: [cap(per), 'Measured', 'Judged', 'CSAT (1–5)'], rows: rows.map((r) => [r.label, fix(r.quality, 0), fix(r.judged_quality, 0), fix(r.csat, 1)]) }}
        legend={
          <>
            <LegendItem color={c[2]} label="Measured" />
            <LegendItem color={c[1]} label="Judged" dashed />
          </>
        }
        empty={empty}
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis {...axisProps(t)} domain={[0, 100]} width={52} label={axisLabel('Score', t)} />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v) => fix(v as number, 0)} />
            <Line dataKey="quality" name="Measured" stroke={c[2]} strokeWidth={2} dot={rows.length < 40 ? { r: 2 } : false} isAnimationActive={anim} />
            <Line dataKey="judged_quality" name="Judged" stroke={c[1]} strokeWidth={2} strokeDasharray="5 4" dot={false} isAnimationActive={anim} />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Caller sentiment"
        subtitle="Average mood over the call (solid) and at its end (dashed), −1 to +1"
        icon={<Smiley size={15} />}
        summary={`Average caller sentiment ${signed(meanOf(rows, (r) => r.sentiment))}, at the end of calls ${signed(meanOf(rows, (r) => r.sentiment_end))}, on a scale from −1 (very negative) to +1 (very positive).`}
        table={{ columns: [cap(per), 'Average', 'End of call'], rows: rows.map((r) => [r.label, signed(r.sentiment), signed(r.sentiment_end)]) }}
        legend={
          <>
            <LegendItem color={c[4]} label="Average" />
            <LegendItem color={c[5]} label="End of call" dashed />
            <LegendItem color={t.muted} label="Neutral (0)" dashed />
          </>
        }
        empty={empty}
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis {...axisProps(t)} domain={[-1, 1]} ticks={[-1, -0.5, 0, 0.5, 1]} width={52} label={axisLabel('Mood', t)} />
            <ReferenceLine y={0} stroke={t.muted} strokeDasharray="3 3" />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v) => signed(v as number)} />
            <Line dataKey="sentiment" name="Average" stroke={c[4]} strokeWidth={2} dot={rows.length < 40 ? { r: 2 } : false} isAnimationActive={anim} />
            <Line dataKey="sentiment_end" name="End of call" stroke={c[5]} strokeWidth={2} strokeDasharray="5 4" dot={false} isAnimationActive={anim} />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Answer delay"
        subtitle="Caller stops → VESPER's first sound: median and 95th percentile (lower is better)"
        icon={<Clock size={15} />}
        summary={`Median answer delay averaged ${ms(meanOf(rows, (r) => r.response_p50_ms))}; the slow tail (95th percentile) averaged ${ms(meanOf(rows, (r) => r.response_p95_ms))}.`}
        table={{ columns: [cap(per), 'Median (p50)', 'p95'], rows: rows.map((r) => [r.label, ms(r.response_p50_ms), ms(r.response_p95_ms)]) }}
        legend={
          <>
            <LegendItem color={c[0]} label="Median (p50)" />
            <LegendItem color={c[3]} label="p95" dashed />
          </>
        }
        empty={empty}
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis {...axisProps(t)} width={52} label={axisLabel('Seconds', t)} />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v) => (v === null || v === undefined ? '–' : `${(v as number).toFixed(2)} s`)} />
            <Line dataKey="p50_s" name="Median (p50)" stroke={c[0]} strokeWidth={2} dot={rows.length < 40 ? { r: 2 } : false} isAnimationActive={anim} />
            <Line dataKey="p95_s" name="p95" stroke={c[3]} strokeWidth={2} strokeDasharray="5 4" dot={false} isAnimationActive={anim} />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Interruptions and errors"
        subtitle="Times the caller cut VESPER off per call (line); errors and provider failovers (bars)"
        icon={<Warning size={15} />}
        summary={`On average ${fix(meanOf(rows, (r) => r.interruptions_per_call), 2)} interruptions per call; ${rows.reduce((a, r) => a + r.errors, 0)} errors and ${rows.reduce((a, r) => a + r.failovers, 0)} failovers in the period.`}
        table={{ columns: [cap(per), 'Interruptions / call', 'Errors', 'Failovers', 'Caller turns / call'], rows: rows.map((r) => [r.label, fix(r.interruptions_per_call, 2), r.errors, r.failovers, fix(r.user_turns_per_call, 1)]) }}
        legend={
          <>
            <LegendItem color={c[5]} label="Interruptions / call" />
            <LegendItem color={t.error} label="Errors" dot />
            <LegendItem color={c[6]} label="Failovers" dot />
          </>
        }
        empty={empty}
      >
        <ResponsiveContainer width="100%" height="100%">
          <ComposedChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis yAxisId="rate" {...axisProps(t)} width={52} label={axisLabel('Per call', t)} />
            <YAxis yAxisId="n" orientation="right" allowDecimals={false} {...axisProps(t)} width={48} label={axisLabel('Count', t, 'right')} />
            <Tooltip {...tip} labelFormatter={labelOf} />
            <Bar yAxisId="n" dataKey="errors" name="Errors" stackId="e" fill={t.error} maxBarSize={22} isAnimationActive={anim} />
            <Bar yAxisId="n" dataKey="failovers" name="Failovers" stackId="e" fill={c[6]} radius={[3, 3, 0, 0]} maxBarSize={22} isAnimationActive={anim} />
            <Line yAxisId="rate" dataKey="interruptions_per_call" name="Interruptions / call" stroke={c[5]} strokeWidth={2} dot={false} isAnimationActive={anim} />
          </ComposedChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Resolution"
        subtitle="Share of calls resolved (solid) and of calls that reached their flow's goal (dashed)"
        icon={<Target size={15} />}
        summary={`Resolved rate averaged ${fix(meanOf(rows, (r) => r.resolved_pct), 0)}%; goal rate ${fix(meanOf(rows, (r) => r.goal_pct), 0)}%.`}
        table={{ columns: [cap(per), 'Resolved', 'Goal reached'], rows: rows.map((r) => [r.label, r.resolved_pct === null ? '–' : `${r.resolved_pct}%`, r.goal_pct === null ? '–' : `${r.goal_pct}%`]) }}
        legend={
          <>
            <LegendItem color={t.success} label="Resolved" />
            <LegendItem color={c[1]} label="Goal reached" dashed />
          </>
        }
        empty={empty}
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis {...axisProps(t)} domain={[0, 100]} width={52} unit="%" label={axisLabel('Share of calls', t)} />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v) => (v === null || v === undefined ? '–' : `${v}%`)} />
            <Line dataKey="resolved_pct" name="Resolved" stroke={t.success} strokeWidth={2} dot={rows.length < 40 ? { r: 2 } : false} isAnimationActive={anim} />
            <Line dataKey="goal_pct" name="Goal reached" stroke={c[1]} strokeWidth={2} strokeDasharray="5 4" dot={false} isAnimationActive={anim} />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Cost and tokens"
        subtitle="Provider cost (bars) and LLM tokens (line)"
        icon={<CurrencyDollar size={15} />}
        summary={`${usd(rows.reduce((a, r) => a + r.cost_usd, 0))} and ${count(rows.reduce((a, r) => a + r.tokens, 0))} tokens in the period.`}
        table={{ columns: [cap(per), 'Cost', 'Tokens'], rows: rows.map((r) => [r.label, usd(r.cost_usd), count(r.tokens)]) }}
        legend={
          <>
            <LegendItem color={c[6]} label="Cost" dot />
            <LegendItem color={c[2]} label="Tokens" />
          </>
        }
        empty={empty}
        className="lg:col-span-2 2xl:col-span-1"
      >
        <ResponsiveContainer width="100%" height="100%">
          <ComposedChart {...commonChart(rows)}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            {xAxis(t, rows)}
            <YAxis yAxisId="usd" {...axisProps(t)} width={60} tickFormatter={(v) => `$${v}`} label={axisLabel('USD', t)} />
            <YAxis yAxisId="tok" orientation="right" {...axisProps(t)} width={58} tickFormatter={(v) => count(v as number)} label={axisLabel('Tokens', t, 'right')} />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v, name) => (name === 'Cost' ? usd(v as number) : count(v as number))} />
            <Bar yAxisId="usd" dataKey="cost_usd" name="Cost" fill={c[6]} radius={[3, 3, 0, 0]} maxBarSize={28} isAnimationActive={anim} />
            <Line yAxisId="tok" dataKey="tokens" name="Tokens" stroke={c[2]} strokeWidth={2} dot={false} isAnimationActive={anim} />
          </ComposedChart>
        </ResponsiveContainer>
      </ChartCard>
    </div>
  );
}

const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
