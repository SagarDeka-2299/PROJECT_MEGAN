import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { installDomStubs } from '../../features/insight/testing';
import { api } from '../../lib/api';
import * as router from '../../lib/router';
import { DASHBOARD_30D, emptyDashboard, FIXTURE_NOW, makeDashboard } from './__fixtures__/dashboard';
import AnalyticsPage, { tzName } from './AnalyticsPage';
import { buildCells, streaks } from './ActivityCalendar';
import { usageRows } from './ProviderUsage';
import { allowedBuckets, bounds, defaultBucket, formatPeriod, parsePeriod, withRange } from './range';
import { matchesTopic } from './RecentCalls';
import { channelRows, dailyActivity, dayKeyAt, delta, emotionDistribution, emotionShareRows, heatLevel, heatmapSummary, kpis, latencyBins, moodArcChange, moodArcRows, outcomeRows, qualityBins, sentimentBins, taskLabel, taskOrder, tickLabel, trendRows } from './shape';
import { spotlight } from './SpotlightCard';

beforeAll(installDomStubs);
afterEach(() => vi.restoreAllMocks());

const NOW = new Date(2026, 10, 22, 15, 30); // local Sat Nov 22 2026, 15:30
const DAY = 86_400_000;

describe('period: ranges, buckets and the address', () => {
  it('reads #analytics/<range>/<bucket>, with sensible fallbacks', () => {
    expect(parsePeriod(['30d', 'day'], NOW)).toEqual({ range: '30d', bucket: 'day' });
    expect(parsePeriod(['90d'], NOW)).toEqual({ range: '90d', bucket: 'week' });
    expect(parsePeriod(['12m'], NOW).bucket).toBe('month');
    expect(parsePeriod(['today'], NOW).bucket).toBe('hour');
    expect(parsePeriod([], NOW)).toEqual({ range: '30d', bucket: 'day' });
    expect(parsePeriod(['nonsense', 'decade'], NOW)).toEqual({ range: '30d', bucket: 'day' });
    // An hour bucket over 12 months would be 8,760 points: not allowed.
    expect(parsePeriod(['12m', 'hour'], NOW).bucket).toBe('month');
    expect(parsePeriod(['2026-10-01..2026-10-31', 'week'], NOW)).toEqual({ range: 'custom', bucket: 'week', from: '2026-10-01', to: '2026-10-31' });
    expect(formatPeriod({ range: 'custom', bucket: 'day', from: '2026-10-01', to: '2026-10-31' })).toEqual(['2026-10-01..2026-10-31', 'day']);
  });

  it('computes local-midnight bounds ending now', () => {
    const today = bounds({ range: 'today' }, NOW);
    expect(new Date(today.from).getHours()).toBe(0);
    expect(new Date(today.from).getDate()).toBe(22);
    expect(today.to).toBe(NOW.getTime() + 1);
    const week = bounds({ range: '7d' }, NOW);
    expect(new Date(week.from).getDate()).toBe(16);
    const year = bounds({ range: '12m' }, NOW);
    expect(new Date(year.from)).toEqual(new Date(2025, 11, 1));
    const custom = bounds({ range: 'custom', from: '2026-10-31', to: '2026-10-01' }, NOW);
    expect(new Date(custom.from)).toEqual(new Date(2026, 9, 1));
    expect(new Date(custom.to)).toEqual(new Date(2026, 10, 1));
  });

  it('offers the buckets that fit the span', () => {
    expect(allowedBuckets(DAY)).toEqual(['hour', 'day']);
    expect(allowedBuckets(30 * DAY)).toEqual(['day', 'week']);
    expect(allowedBuckets(365 * DAY)).toEqual(['day', 'week', 'month']);
    expect(defaultBucket('custom', 5 * DAY)).toBe('day');
    expect(defaultBucket('custom', 150 * DAY)).toBe('week');
    // Switching range picks that range's default bucket.
    expect(withRange({ range: '30d', bucket: 'day' }, '12m', NOW).bucket).toBe('month');
    expect(withRange({ range: '30d', bucket: 'week' }, 'today', NOW).bucket).toBe('hour');
    const custom = withRange({ range: '30d', bucket: 'day' }, 'custom', NOW);
    expect(custom.range).toBe('custom');
    expect(custom.to).toBe('2026-11-22');
  });

  it('names the time zone', () => {
    expect(tzName(60)).toMatch(/UTC\+01:00$/);
    expect(tzName(-330)).toMatch(/UTC−05:30$/);
  });
});

describe('shaping the dashboard', () => {
  const d = DASHBOARD_30D;

  it('labels buckets in the server zone', () => {
    const t = Date.UTC(2026, 10, 3, 14);
    expect(tickLabel(t, 'hour', 0)).toBe('14:00');
    expect(tickLabel(Date.UTC(2026, 10, 3, 0), 'hour', 0)).toBe('Nov 3');
    expect(tickLabel(t, 'day', 0)).toBe('Nov 3');
    expect(tickLabel(t, 'day', 600)).toBe('Nov 4'); // 14:00 UTC is past midnight at UTC+10
    expect(tickLabel(t, 'month', 0)).toBe("Nov '26");
    expect(dayKeyAt(Date.UTC(2026, 0, 1, 23), 120)).toBe('2026-01-02');
  });

  it('keeps every bucket, empty ones as zero counts and null averages', () => {
    const rows = trendRows(d.series, 'day', 0);
    expect(rows).toHaveLength(30);
    const quiet = rows.find((r) => r.calls === 0);
    expect(quiet).toBeDefined();
    expect(quiet!.quality).toBeNull();
    expect(quiet!.p50_s).toBeNull();
    const busy = rows.find((r) => r.calls > 0)!;
    expect(busy.p50_s).toBeCloseTo((busy.response_p50_ms ?? 0) / 1000, 1);
    if (busy.resolved_rate !== null) expect(busy.resolved_pct).toBeCloseTo(busy.resolved_rate * 100, 0);
  });

  it('computes deltas the right way for each kind of number', () => {
    expect(delta(12, 10)).toBeCloseTo(0.2);
    expect(delta(0.6, 0.5, 'points')).toBeCloseTo(0.1);
    expect(delta(0.2, -0.2, { scale: 2 })).toBeCloseTo(0.2);
    expect(delta(null, 3)).toBeNull();
    expect(delta(5, 0)).toBeNull();
    const k = kpis(d);
    expect(k.map((x) => x.key)).toEqual(['calls', 'minutes', 'avg', 'quality', 'judged', 'sentiment', 'delay', 'resolved', 'interruptions', 'negative', 'cost']);
    expect(k.find((x) => x.key === 'delay')!.better).toBe('down');
    expect(k.find((x) => x.key === 'negative')!.better).toBe('down');
    expect(k.find((x) => x.key === 'interruptions')!.better).toBe('down');
    expect(k.find((x) => x.key === 'calls')!.change).toBeCloseTo((d.overview.calls - d.previous.calls) / d.previous.calls);
    expect(k.find((x) => x.key === 'calls')!.trend).toHaveLength(d.series.length);
  });

  it('scales the heatmap into four steps, any call visible', () => {
    expect(heatLevel(0, 10)).toBe(0);
    expect(heatLevel(1, 100)).toBe(1);
    expect(heatLevel(50, 100)).toBe(2);
    expect(heatLevel(76, 100)).toBe(4);
    expect(heatLevel(100, 100)).toBe(4);
    expect(heatLevel(3, 0)).toBe(0);
    const s = heatmapSummary(d.heatmap.calls);
    expect(s.total).toBe(d.overview.calls);
    expect(s.slot!.value).toBe(d.heatmap.max_calls);
    expect(heatmapSummary([[0, 0]]).slot).toBeNull();
  });

  it('turns emotions into shares', () => {
    const dist = emotionDistribution(d.emotions);
    expect(dist[0].emotion).toBe('neutral');
    expect(dist.reduce((a, e) => a + e.share, 0)).toBeCloseTo(1);
    expect(dist.find((e) => e.emotion === 'anger')?.negative).toBe(true);
    const { rows, emotions } = emotionShareRows(d.emotion_series, 'day', 0);
    expect(rows).toHaveLength(30);
    for (const r of rows) {
      const sum = emotions.reduce((a, e) => a + Number(r[e]), 0);
      if (Number(r.lines) > 0) expect(sum).toBeCloseTo(1);
      else expect(sum).toBe(0);
    }
  });

  it('labels the histograms and the mood arc', () => {
    expect(sentimentBins(d.sentiment_histogram)[0].label).toBe('−1.0 to −0.8');
    expect(qualityBins(d.quality_histogram)[9].label).toBe('90–100');
    const lat = latencyBins(d.latency_histogram);
    expect(lat).toHaveLength(11);
    expect(lat[0].label).toBe('0–0.5 s');
    expect(lat[10].label).toBe('5 s+');
    expect(lat[4].slow).toBe(true);
    expect(moodArcRows([0.1, null, 0.3]).map((r) => r.label)).toEqual(['Start', '10%', 'End']);
    expect(moodArcChange([-0.4, null, 0.2])).toEqual({ start: -0.4, end: 0.2, change: expect.closeTo(0.6) });
    expect(moodArcChange([null, 0.1])).toBeNull();
  });

  it('orders channels and outcomes', () => {
    expect(channelRows({ phone: 3, webrtc: 5, browser: 1, kiosk: 1 }).map((r) => r.key)).toEqual(['webrtc', 'browser', 'phone', 'kiosk']);
    expect(outcomeRows({ unknown: 1, resolved: 4, abandoned: 2 }).map((r) => r.label)).toEqual(['Resolved', 'Abandoned', 'Unknown']);
  });

  it('feeds the calendar and the spotlight from a 12-month day series', () => {
    const year = makeDashboard({ bucket: 'day', from: FIXTURE_NOW - 365 * DAY, to: FIXTURE_NOW, tz: 0 });
    const daily = dailyActivity(year.series, 0);
    expect(daily.length).toBeGreaterThanOrEqual(365);
    expect(new Set(daily.map((x) => x.date)).size).toBe(daily.length);
    const cells = buildCells(daily);
    expect(cells[0].week).toBe(0);
    expect(cells.at(-1)!.week).toBeGreaterThanOrEqual(52);
    const st = streaks(cells);
    expect(st.total).toBe(daily.reduce((a, x) => a + x.value, 0));
    expect(st.longest).toBeGreaterThan(0);
    expect(streaks([{ value: 1 }, { value: 2 }, { value: 0 }, { value: 3 }])).toEqual({ total: 6, active: 3, longest: 2, current: 1 });
    const w = spotlight(daily, 90);
    expect(w.bars).toHaveLength(13);
    const s7 = spotlight(daily, 7);
    expect(s7.bars).toHaveLength(7);
    expect(s7.total).toBe(daily.slice(-7).reduce((a, x) => a + x.value, 0));
    expect(spotlight([{ date: '2026-01-01', value: 1 }], 7).change).toBeNull();
  });

  it('names provider tasks and sums their usage', () => {
    expect(taskOrder(['tts', 'insight-analyze', 'llm', 'stt'])).toEqual(['stt', 'llm', 'tts', 'insight-analyze']);
    expect(taskLabel('insight-reflect')).toBe('Insight · reflect');
    const { rows, sum } = usageRows({ llm: { requests: 2, input_tokens: 100, output_tokens: 20, cost_usd: 0.01, audio_ms: 0 }, stt: { requests: 3, input_tokens: 0, output_tokens: 0, cost_usd: 0.02, audio_ms: 4000 } });
    expect(rows.map((r) => r.task)).toEqual(['stt', 'llm']);
    expect(sum.requests).toBe(5);
    expect(sum.cost_usd).toBeCloseTo(0.03);
  });

  it('matches topics against summaries', () => {
    expect(matchesTopic('Caller booked a table for four', 'booking a table')).toBe(false);
    expect(matchesTopic('Asked about parking near the restaurant.', 'parking')).toBe(true);
    expect(matchesTopic('anything', null)).toBe(true);
  });
});

describe('the Analytics page', () => {
  beforeEach(() => vi.useFakeTimers({ toFake: ['Date'], now: FIXTURE_NOW }));
  afterEach(() => vi.useRealTimers());
  function mockApi(dash = DASHBOARD_30D) {
    const dashboard = vi.spyOn(api, 'dashboard').mockImplementation(async (p) => (p.bucket === 'day' && p.from! < FIXTURE_NOW - 200 * DAY ? makeDashboard({ bucket: 'day', from: p.from!, to: p.to!, tz: 0 }) : dash));
    vi.spyOn(api, 'calls').mockResolvedValue({ calls: [], latency: { llm: { requests: 4, avg_ms: 900, p50_ms: 800, p95_ms: 1500, first_byte_ms: 320, output_tokens: 400, generating_ms: 4000, audio_ms: 0, busy_ms: 3600, by_input: [{ min_tokens: 100, max_tokens: 900, requests: 4, avg_ms: 900, p95_ms: 1500 }] } }, usage: { llm: { requests: 4, input_tokens: 4000, output_tokens: 400, cost_usd: 0.02, audio_ms: 0 } } });
    return dashboard;
  }

  it('shows KPIs, trends and the recent calls, and asks for the right period', async () => {
    const dashboard = mockApi();
    render(<AnalyticsPage parts={['30d', 'day']} />);
    expect(await screen.findByText('Measured quality')).toBeInTheDocument();
    const first = dashboard.mock.calls[0][0];
    expect(first.bucket).toBe('day');
    expect(first.to! - first.from!).toBeGreaterThan(29 * DAY);
    expect(screen.getByText('Median answer delay')).toBeInTheDocument();
    expect(screen.getByRole('img', { name: /Calls and talk minutes/ })).toBeInTheDocument();
    expect(screen.getByRole('img', { name: /When people call/ })).toBeInTheDocument();
    expect(await screen.findByText('LLM tokens in · out')).toBeInTheDocument();
    // A chart can be read as a table.
    fireEvent.click(screen.getByRole('button', { name: 'Show Call quality as a table' }));
    expect(screen.getByRole('table', { name: /Call quality/ })).toBeInTheDocument();
  });

  it('changes the bucket through the address', async () => {
    mockApi();
    const nav = vi.spyOn(router, 'navigate').mockImplementation(() => {});
    render(<AnalyticsPage parts={['30d', 'day']} />);
    await screen.findByText('Measured quality');
    fireEvent.click(within(screen.getByRole('radiogroup', { name: 'Bucket' })).getByRole('radio', { name: 'Week' }));
    expect(nav).toHaveBeenCalledWith('analytics', ['30d', 'week'], true);
    fireEvent.click(within(screen.getByRole('radiogroup', { name: 'Period' })).getByRole('radio', { name: '12 months' }));
    expect(nav).toHaveBeenLastCalledWith('analytics', ['12m', 'month'], true);
  });

  it('filters recent calls by a topic and opens a call in History', async () => {
    mockApi();
    const nav = vi.spyOn(router, 'navigate').mockImplementation(() => {});
    render(<AnalyticsPage parts={['30d', 'day']} />);
    const table = await screen.findByRole('table', { name: /Recent calls/ });
    const before = within(table).getAllByRole('link').length;
    fireEvent.click(screen.getByRole('button', { name: /^Parking/ }));
    await waitFor(() => expect(screen.getByText(/Summaries mentioning “parking”/)).toBeInTheDocument());
    const rows = within(screen.getByRole('table', { name: /Recent calls/ })).queryAllByRole('link');
    expect(rows.length).toBeLessThan(before);
    const all = within(table).queryAllByRole('link');
    if (rows[0] ?? all[0]) {
      fireEvent.keyDown(rows[0] ?? all[0], { key: 'Enter' });
      expect(nav).toHaveBeenCalledWith('history', [expect.any(String)]);
    }
  });

  it('explains when nothing has been analysed yet', async () => {
    mockApi(emptyDashboard('day', FIXTURE_NOW - 30 * DAY, FIXTURE_NOW));
    render(<AnalyticsPage parts={['30d', 'day']} />);
    expect(await screen.findByText('No analysed calls in this period')).toBeInTheDocument();
    expect(screen.getByText(/analysed in the background/)).toBeInTheDocument();
  });

  it('says so when the dashboard fails', async () => {
    vi.spyOn(api, 'dashboard').mockRejectedValue(new Error('/api/insight/dashboard: HTTP 404'));
    vi.spyOn(api, 'calls').mockResolvedValue({ calls: [], latency: null, usage: null });
    await act(async () => {
      render(<AnalyticsPage parts={[]} />);
    });
    expect(await screen.findByText('Analytics are unavailable')).toBeInTheDocument();
  });
});
