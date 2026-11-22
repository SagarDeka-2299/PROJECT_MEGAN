// How callers felt: which emotions, how that moved over the period, the
// spread of moods, and how mood moves from the start to the end of a call.

import { ChartLineUp, Heart, Smiley, SmileyMeh, TrendDown } from '@phosphor-icons/react';
import { Bar, BarChart, CartesianGrid, Cell, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { axisLabel, axisProps, BarRow, ChartCard, LegendItem, tooltipProps, useChartTheme } from '../../features/insight/chart';
import type { Dashboard } from '../../lib/api';
import { count, moodWord, percent, signed, words } from '../../lib/format';
import type { Bucket } from './range';
import { emotionDistribution, emotionShareRows, meanOf, moodArcChange, moodArcRows, sentimentBins } from './shape';

export function EmotionCharts({ d, bucket, tz }: { d: Dashboard; bucket: Bucket; tz: number }) {
  const t = useChartTheme();
  const tip = tooltipProps(t);
  const dist = emotionDistribution(d.emotions);
  const totalLines = dist.reduce((a, e) => a + e.count, 0);
  const maxCount = Math.max(1, ...dist.map((e) => e.count));
  const { rows, emotions } = emotionShareRows(d.emotion_series, bucket, tz);
  const negShare = dist.filter((e) => e.negative).reduce((a, e) => a + e.share, 0);
  const sBins = sentimentBins(d.sentiment_histogram);
  const arc = moodArcRows(d.mood_arc);
  const arcChange = moodArcChange(d.mood_arc);
  const emptyLines = totalLines === 0 ? 'No rated caller lines in this period.' : undefined;
  const per = bucket;
  const labelOf = (_: unknown, payload: readonly any[] | undefined) => (payload && payload[0]?.payload?.label) ?? '';
  const sentColor = (mid: number) => (mid <= -0.15 ? t.error : mid >= 0.15 ? t.success : t.muted);

  return (
    <div className="grid grid-cols-1 gap-3 lg:grid-cols-2 2xl:grid-cols-3">
      <ChartCard
        title="Caller emotions"
        subtitle={`${count(totalLines)} caller lines rated · ${percent(negShare)} negative`}
        icon={<Heart size={15} />}
        summary={dist.length ? `Most common: ${dist.slice(0, 3).map((e) => `${e.emotion} ${percent(e.share)}`).join(', ')}. Negative emotions make up ${percent(negShare)} of lines.` : 'No rated lines.'}
        table={{ columns: ['Emotion', 'Lines', 'Share', 'Negative'], rows: dist.map((e) => [words(e.emotion), e.count, percent(e.share, 1), e.negative ? 'yes' : 'no']) }}
        height={Math.max(160, dist.length * 30)}
        empty={emptyLines}
      >
        <div className="grid grid-cols-1 gap-0.5">
          {dist.map((e) => (
            <BarRow
              key={e.emotion}
              label={
                <span className="inline-flex items-center gap-1.5">
                  <span className="size-2 rounded-full" style={{ background: t.emotion[e.emotion] ?? t.muted }} aria-hidden />
                  {words(e.emotion)}
                  {e.negative && <span className="text-[10px] text-muted">(neg.)</span>}
                </span>
              }
              value={e.count}
              max={maxCount}
              color={t.emotion[e.emotion] ?? t.muted}
              text={`${count(e.count)} · ${percent(e.share)}`}
            />
          ))}
        </div>
      </ChartCard>

      <ChartCard
        title="Emotions over time"
        subtitle={`Each ${per}'s caller lines by emotion (100% = all lines that ${per})`}
        icon={<ChartLineUp size={15} />}
        summary={`Share of each emotion per ${per}. Overall the most common were ${emotions.slice(0, 3).join(', ') || 'none'}.`}
        table={{ columns: [per[0].toUpperCase() + per.slice(1), 'Lines', ...emotions.map(words)], rows: rows.map((r) => [String(r.label), Number(r.lines), ...emotions.map((e) => percent(Number(r[e]), 0))]) }}
        legend={emotions.slice(0, 8).map((e) => <LegendItem key={e} color={t.emotion[e] ?? t.muted} label={words(e)} dot />)}
        empty={emptyLines}
      >
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={rows} margin={{ top: 8, right: 8, bottom: 0, left: 0 }} barCategoryGap="12%">
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="tick" {...axisProps(t)} minTickGap={18} interval="preserveStartEnd" height={22} />
            <YAxis {...axisProps(t)} domain={[0, 1]} ticks={[0, 0.25, 0.5, 0.75, 1]} tickFormatter={(v) => `${Math.round(v * 100)}%`} width={52} label={axisLabel('Share of lines', t)} />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v, name) => [percent(v as number), words(String(name))]} itemSorter={(i) => -(i.value as number)} />
            {emotions.map((e, i) => (
              <Bar key={e} dataKey={e} stackId="emo" fill={t.emotion[e] ?? t.series[i % 8]} isAnimationActive={t.animate} radius={i === emotions.length - 1 ? [3, 3, 0, 0] : 0} />
            ))}
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Negative emotion"
        subtitle={`Share of caller lines with a negative emotion per ${per} (lower is better)`}
        icon={<TrendDown size={15} />}
        summary={`Negative share averaged ${meanOf(rows, (r) => (r.negative_pct as number | null) ?? null)?.toFixed(0) ?? '–'}% of lines per ${per}.`}
        table={{ columns: [per[0].toUpperCase() + per.slice(1), 'Negative share'], rows: rows.map((r) => [String(r.label), r.negative_pct === null ? '–' : `${r.negative_pct}%`]) }}
        legend={<LegendItem color={t.error} label="Negative share" />}
        empty={emptyLines}
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart data={rows} margin={{ top: 8, right: 8, bottom: 0, left: 0 }}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="tick" {...axisProps(t)} minTickGap={18} interval="preserveStartEnd" height={22} />
            <YAxis {...axisProps(t)} domain={[0, 'auto']} unit="%" width={58} label={axisLabel('Lines', t)} />
            <Tooltip {...tip} labelFormatter={labelOf} formatter={(v) => (v === null || v === undefined ? '–' : `${v}%`)} />
            <Line dataKey="negative_pct" name="Negative share" stroke={t.error} strokeWidth={2} dot={rows.length < 40 ? { r: 2 } : false} isAnimationActive={t.animate} />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Mood spread"
        subtitle="Caller lines by sentiment, from very negative (−1) to very positive (+1)"
        icon={<SmileyMeh size={15} />}
        summary={`${count(sBins.filter((b) => b.mid < -0.15).reduce((a, b) => a + b.value, 0))} negative, ${count(sBins.filter((b) => Math.abs(b.mid) < 0.15).reduce((a, b) => a + b.value, 0))} neutral and ${count(sBins.filter((b) => b.mid > 0.15).reduce((a, b) => a + b.value, 0))} positive lines.`}
        table={{ columns: ['Sentiment', 'Lines'], rows: sBins.map((b) => [b.label, b.value]) }}
        legend={
          <>
            <LegendItem color={t.error} label="Negative" dot />
            <LegendItem color={t.muted} label="Neutral" dot />
            <LegendItem color={t.success} label="Positive" dot />
          </>
        }
        empty={emptyLines}
      >
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={sBins} margin={{ top: 8, right: 8, bottom: 14, left: 0 }}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="mid" {...axisProps(t)} tickFormatter={(v) => signed(v as number, 1)} height={30} label={axisLabel('Sentiment', t, 'bottom')} />
            <YAxis {...axisProps(t)} allowDecimals={false} width={52} label={axisLabel('Lines', t)} />
            <Tooltip {...tip} labelFormatter={(_, p) => (p && p[0]?.payload?.label) ?? ''} formatter={(v) => [count(v as number), 'Lines']} />
            <Bar dataKey="value" name="Lines" radius={[3, 3, 0, 0]} isAnimationActive={t.animate}>
              {sBins.map((b) => (
                <Cell key={b.label} fill={sentColor(b.mid)} />
              ))}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Mood through a call"
        subtitle="Average caller mood by tenth of the call, start to end"
        icon={<Smiley size={15} />}
        summary={arcChange ? `Callers start ${moodWord(arcChange.start)} (${signed(arcChange.start)}) and end ${moodWord(arcChange.end)} (${signed(arcChange.end)}): a change of ${signed(arcChange.change)}.` : 'Not enough rated lines to tell.'}
        table={{ columns: ['Point in the call', 'Average mood'], rows: arc.map((a) => [a.label, signed(a.mood)]) }}
        legend={
          <>
            <LegendItem color={t.series[2]} label="Average mood" />
            <LegendItem color={t.muted} label="Neutral (0)" dashed />
            {arcChange && (
              <span className="font-medium text-ink-2">
                {arcChange.change >= 0 ? '↑' : '↓'} {signed(arcChange.change)} from start to end
              </span>
            )}
          </>
        }
        empty={arcChange ? undefined : 'Not enough rated lines to tell.'}
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart data={arc} margin={{ top: 8, right: 12, bottom: 14, left: 0 }}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="label" {...axisProps(t)} interval={0} height={30} tick={{ fill: t.text, fontSize: 10 }} label={axisLabel('Through the call', t, 'bottom')} />
            <YAxis {...axisProps(t)} domain={[-1, 1]} ticks={[-1, -0.5, 0, 0.5, 1]} width={52} label={axisLabel('Mood', t)} />
            <ReferenceLine y={0} stroke={t.muted} strokeDasharray="3 3" />
            <Tooltip {...tip} formatter={(v) => [`${signed(v as number)} (${moodWord(v as number)})`, 'Average mood']} />
            <Line dataKey="mood" name="Average mood" stroke={t.series[2]} strokeWidth={2.5} dot={{ r: 3 }} isAnimationActive={t.animate} />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>
    </div>
  );
}
