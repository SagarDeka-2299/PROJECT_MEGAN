// The Analytics page: how calls went over a period, bucketed by hour, day,
// week or month. KPIs with their change vs the period before, trends, when
// people call, how they felt, how calls ended, and what the providers cost.
// Reloads by itself when vesperd analyses a call (topic `insight`).

import { ArrowClockwise, CalendarBlank, ChartLine, Globe } from '@phosphor-icons/react';
import { useMemo, useState, type ReactNode } from 'react';
import { Button, Card, CardBody, CardHeader, EmptyState, Input, Segmented, Skeleton, Stat } from '../../components/ui';
import { useLoad, useOnTopic } from '../../features/insight/hooks';
import { api, type Dashboard } from '../../lib/api';
import { tzOffsetMinutes } from '../../lib/format';
import { navigate } from '../../lib/router';
import { ActivityCalendar } from './ActivityCalendar';
import { ChannelsOutcomes, Histograms, TopicsIssues } from './Breakdowns';
import { EmotionCharts } from './EmotionCharts';
import { ProviderUsage } from './ProviderUsage';
import { RecentCalls } from './RecentCalls';
import { allowedBuckets, bounds, BUCKETS, dateKey, describeBounds, formatPeriod, parsePeriod, RANGES, spanOf, withRange, type Bucket, type Period, type RangeId } from './range';
import { dailyActivity, hasData, kpis, trendRows } from './shape';
import { SpotlightCard } from './SpotlightCard';
import { TrendCharts } from './TrendCharts';
import { WeekHourHeatmap } from './WeekHourHeatmap';

/** "UTC+01:00" for the viewer's offset. */
export function tzName(offset: number): string {
  const sign = offset >= 0 ? '+' : '−';
  const a = Math.abs(offset);
  let zone = '';
  try {
    zone = Intl.DateTimeFormat().resolvedOptions().timeZone ?? '';
  } catch {
    /* no Intl zone */
  }
  return `${zone ? `${zone}, ` : ''}UTC${sign}${String(Math.floor(a / 60)).padStart(2, '0')}:${String(a % 60).padStart(2, '0')}`;
}

function Section({ title, subtitle, children, id }: { title: string; subtitle?: string; children: ReactNode; id: string }) {
  return (
    <section aria-labelledby={id} className="grid grid-cols-1 gap-3">
      <div className="flex flex-wrap items-baseline gap-x-3 pt-2">
        <h2 id={id} className="font-display text-xl font-light text-ink">
          {title}
        </h2>
        {subtitle && <p className="text-xs text-muted">{subtitle}</p>}
      </div>
      {children}
    </section>
  );
}

export default function AnalyticsPage({ parts }: { parts: string[] }) {
  const period = useMemo(() => parsePeriod(parts), [parts]);
  const tz = tzOffsetMinutes();
  // `now` moves on refresh, so "Today" and "7 days" end at the current minute.
  const [now, setNow] = useState(() => new Date());
  const b = useMemo(() => bounds(period, now), [period, now]);
  const dash = useLoad(() => api.dashboard({ bucket: period.bucket, from: b.from, to: b.to, tz }), [period.bucket, b.from, b.to, tz]);
  const yearBounds = useMemo(() => {
    const end = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime();
    return { from: new Date(now.getFullYear(), now.getMonth(), now.getDate() - 364).getTime(), to: Math.min(end, now.getTime() + 1) };
  }, [now]);
  const year = useLoad(() => api.dashboard({ bucket: 'day', from: yearBounds.from, to: yearBounds.to, tz }), [yearBounds.from, yearBounds.to, tz]);
  const [topic, setTopic] = useState<string | null>(null);

  const refresh = () => setNow(new Date());
  useOnTopic('insight', refresh, 800);

  const go = (p: Period) => navigate('analytics', formatPeriod(p), true);
  const span = spanOf(period, now);
  const allowed = allowedBuckets(span);
  const d = dash.data;
  const tzLabel = tzName(tz);

  return (
    <div className="grid grid-cols-1 gap-4">
      <Toolbar
        period={period}
        allowed={allowed}
        onRange={(r) => go(withRange(period, r, now))}
        onDates={(from, to) => go(withRange(period, 'custom', now, from, to))}
        onBucket={(bk) => go({ ...period, bucket: bk })}
        onRefresh={refresh}
        loading={dash.loading}
        subtitle={`${describeBounds(b)} · ${tzLabel}`}
      />

      {dash.error && !d ? (
        <Card>
          <EmptyState icon={<ChartLine size={36} />} title="Analytics are unavailable" action={<Button onClick={dash.reload}>Try again</Button>}>
            {`vesperd did not answer the dashboard (${dash.error.message}). Call insight may be turned off ([insight] enabled), or vesperd is not reachable.`}
          </EmptyState>
        </Card>
      ) : !d ? (
        <LoadingSkeleton />
      ) : !hasData(d) ? (
        <>
          <Card>
            <EmptyState icon={<ChartLine size={36} />} title="No analysed calls in this period" action={<Button onClick={() => go(withRange(period, '12m', now))}>Show the last 12 months</Button>}>
              Calls are analysed in the background a few moments after they end: VESPER measures the answer delays and interruptions, rates the caller's mood line by line and summarises the call. Once a call has been analysed its numbers show up here.
            </EmptyState>
          </Card>
          <ProviderUsage />
        </>
      ) : (
        <Body d={d} period={period} tz={tz} tzLabel={tzLabel} year={year.data} topic={topic} setTopic={setTopic} />
      )}
    </div>
  );
}

function Body({ d, period, tz, tzLabel, year, topic, setTopic }: { d: Dashboard; period: Period; tz: number; tzLabel: string; year: Dashboard | undefined; topic: string | null; setTopic: (t: string | null) => void }) {
  const rows = useMemo(() => trendRows(d.series, period.bucket, tz), [d.series, period.bucket, tz]);
  const tiles = useMemo(() => kpis(d), [d]);
  const daily = useMemo(() => (year ? dailyActivity(year.series, tz) : []), [year, tz]);
  return (
    <>
      <section aria-label="Key numbers, with the change against the previous period" className="grid grid-cols-1 gap-3 min-[480px]:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
        {tiles.map((k) => (
          <Stat key={k.key} label={k.label} value={k.value} unit={k.unit} change={k.change} better={k.better} trend={k.trend} hint={k.hint} />
        ))}
      </section>

      <Section id="an-trends" title="Trends" subtitle={`${BUCKETS.find((x) => x.id === period.bucket)?.label} by ${period.bucket} · empty ${period.bucket}s show as zero or a gap`}>
        <TrendCharts rows={rows} bucket={period.bucket} />
      </Section>

      <Section id="an-usage" title="Usage" subtitle="When people call, and a year of days">
        <div className="grid grid-cols-1 gap-3 xl:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
          <WeekHourHeatmap heatmap={d.heatmap} tzLabel={tzLabel} />
          <Card>
            <CardHeader icon={<CalendarBlank size={15} />} title="Calls per day" subtitle="The last 7, 30 or 90 days" />
            <CardBody>{daily.length ? <SpotlightCard daily={daily} /> : <Skeleton className="h-52" />}</CardBody>
          </Card>
        </div>
        <Card>
          <CardHeader icon={<CalendarBlank size={15} />} title="A year of calls" subtitle={`Every day of the last twelve months (${tzLabel})`} />
          <CardBody>{daily.length ? <ActivityCalendar data={daily} /> : <Skeleton className="h-44" />}</CardBody>
        </Card>
      </Section>

      <Section id="an-mood" title="Caller emotion and sentiment" subtitle="Each caller line is rated for mood (−1..+1) and emotion">
        <EmotionCharts d={d} bucket={period.bucket} tz={tz} />
      </Section>

      <Section id="an-spread" title="Quality, delay, channels and outcomes">
        <div className="grid grid-cols-1 gap-3 lg:grid-cols-2 2xl:grid-cols-4">
          <Histograms d={d} />
          <ChannelsOutcomes d={d} />
        </div>
      </Section>

      <Section id="an-topics" title="Topics and issues">
        <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
          <TopicsIssues d={d} filter={topic} onFilter={setTopic} />
        </div>
        <RecentCalls calls={d.recent} filter={topic} onClearFilter={() => setTopic(null)} />
      </Section>

      <Section id="an-providers" title="Providers" subtitle="Usage, cost and speed per task">
        <ProviderUsage />
      </Section>
    </>
  );
}

function Toolbar({
  period,
  allowed,
  onRange,
  onDates,
  onBucket,
  onRefresh,
  loading,
  subtitle,
}: {
  period: Period;
  allowed: Bucket[];
  onRange: (r: RangeId) => void;
  onDates: (from: string, to: string) => void;
  onBucket: (b: Bucket) => void;
  onRefresh: () => void;
  loading: boolean;
  subtitle: string;
}) {
  const range = bounds(period);
  const from = period.from ?? dateKey(new Date(range.from));
  const to = period.to ?? dateKey(new Date(range.to - 1));
  return (
    <div className="flex flex-col gap-3 lg:flex-row lg:items-end lg:justify-between">
      <div className="min-w-0">
        <h1 className="font-display text-3xl font-light tracking-tight text-ink">Analytics</h1>
        <p className="mt-0.5 flex items-center gap-1.5 text-xs text-muted">
          <Globe size={13} aria-hidden /> {subtitle}
        </p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <div className="max-w-full overflow-x-auto">
          <Segmented className="whitespace-nowrap" label="Period" value={period.range} onChange={onRange} options={RANGES.map((r) => ({ value: r.id, label: r.label, hint: r.hint }))} />
        </div>
        {period.range === 'custom' && (
          <div className="flex items-center gap-1.5">
            <Input type="date" aria-label="From" value={from} max={to} onChange={(e) => e.target.value && onDates(e.target.value, to)} className="h-8 w-[9.5rem]" />
            <span className="text-muted" aria-hidden>
              –
            </span>
            <Input type="date" aria-label="To" value={to} min={from} onChange={(e) => e.target.value && onDates(from, e.target.value)} className="h-8 w-[9.5rem]" />
          </div>
        )}
        <Segmented label="Bucket" value={period.bucket} onChange={onBucket} options={BUCKETS.filter((x) => allowed.includes(x.id)).map((x) => ({ value: x.id, label: x.label, hint: `One point per ${x.per}` }))} />
        <Button size="sm" variant="secondary" icon={<ArrowClockwise size={14} />} loading={loading} onClick={onRefresh} aria-label="Refresh">
          <span className="hidden sm:inline">Refresh</span>
        </Button>
      </div>
    </div>
  );
}

function LoadingSkeleton() {
  return (
    <div className="grid grid-cols-1 gap-3" aria-busy="true" aria-label="Loading analytics">
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4 2xl:grid-cols-6">
        {Array.from({ length: 11 }, (_, i) => (
          <Skeleton key={i} className="h-28" />
        ))}
      </div>
      <div className="grid grid-cols-1 gap-3 lg:grid-cols-2 2xl:grid-cols-3">
        {Array.from({ length: 3 }, (_, i) => (
          <Skeleton key={i} className="h-72" />
        ))}
      </div>
    </div>
  );
}
