// Provider usage and latency per task (STT, LLM, TTS, judge, embeddings,
// insight): all time from vesperd's trace store, or the live call's.
// Ported from the classic Analytics page (renderUsage, drawLat, byInput,
// renderMods in web/index.html).

import { Cpu, Lightning } from '@phosphor-icons/react';
import { useEffect, useState } from 'react';
import { Card, CardBody, CardHeader, Segmented } from '../../components/ui';
import { useLoad } from '../../features/insight/hooks';
import { api } from '../../lib/api';
import { useConnection } from '../../lib/connection';
import { count, ms, usd } from '../../lib/format';
import { audioTime, realtimeSpeed, taskLabel, taskOrder, tokensPerSecond } from './shape';

type Scope = 'total' | 'live';

interface TaskUsage {
  requests: number;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
  audio_ms: number;
}

/** Usage rows (in task order) and their sums. */
export function usageRows(usage: Record<string, TaskUsage> | null | undefined) {
  const u = usage ?? {};
  const rows = taskOrder(Object.keys(u)).map((task) => ({ task, ...{ requests: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0, audio_ms: 0 }, ...u[task] }));
  const sum = rows.reduce((a, r) => ({ requests: a.requests + r.requests, input_tokens: a.input_tokens + r.input_tokens, output_tokens: a.output_tokens + r.output_tokens, cost_usd: a.cost_usd + r.cost_usd, audio_ms: a.audio_ms + r.audio_ms }), { requests: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0, audio_ms: 0 });
  return { rows, sum };
}

export function ProviderUsage() {
  const live = useConnection((s) => s.usage) as { call?: Record<string, TaskUsage>; total?: Record<string, TaskUsage>; live?: boolean } | null;
  const inCall = useConnection((s) => s.call.active);
  const [scope, setScope] = useState<Scope>('total');
  const calls = useLoad(() => api.calls(), []);
  const [liveLatency, setLiveLatency] = useState<Record<string, any> | null>(null);

  // The live call's latency: polled while it is shown.
  useEffect(() => {
    if (scope !== 'live' || !inCall) return;
    let stop = false;
    const tick = () =>
      api
        .live()
        .then((d) => !stop && setLiveLatency(d?.latency ?? null))
        .catch(() => {});
    tick();
    const t = setInterval(tick, 5000);
    return () => {
      stop = true;
      clearInterval(t);
    };
  }, [scope, inCall]);
  useEffect(() => {
    if (!inCall && scope === 'live') setScope('total');
  }, [inCall, scope]);

  const usage = scope === 'live' ? live?.call : (live?.total ?? (calls.data?.usage as Record<string, TaskUsage> | null));
  const latency = scope === 'live' ? liveLatency : calls.data?.latency;
  const { rows, sum } = usageRows(usage);
  const savedCalls = calls.data?.calls ?? [];
  const talkSecs = savedCalls.reduce((a, c) => a + (c.secs || 0), 0);
  const llm = rows.find((r) => r.task === 'llm');
  const stt = rows.find((r) => r.task === 'stt');
  const tts = rows.find((r) => r.task === 'tts');
  const latTasks = latency ? taskOrder(Object.keys(latency)) : [];

  return (
    <Card>
      <CardHeader
        icon={<Cpu size={15} />}
        title="Provider usage and latency"
        subtitle={scope === 'live' ? 'The call in progress' : 'All calls, all time (from the trace store)'}
        actions={
          <Segmented
            size="sm"
            label="Usage scope"
            value={scope}
            onChange={setScope}
            options={[
              { value: 'total', label: 'All time' },
              ...(inCall ? [{ value: 'live' as Scope, label: 'Live call' }] : []),
            ]}
          />
        }
      />
      <CardBody className="grid grid-cols-1 gap-4">
        <dl className="grid grid-cols-2 gap-3 sm:grid-cols-3 xl:grid-cols-6">
          {[
            ['LLM tokens in · out', llm ? `${count(llm.input_tokens)} · ${count(llm.output_tokens)}` : '–'],
            ['Audio transcribed', stt ? audioTime(stt.audio_ms) : '–'],
            ['Audio spoken', tts ? audioTime(tts.audio_ms) : '–'],
            ['Provider cost', usd(sum.cost_usd)],
            ['Provider requests', count(sum.requests)],
            scope === 'live' ? ['Tasks used', String(rows.length)] : ['Saved calls · talk time', `${savedCalls.length} · ${audioTime(talkSecs * 1000)}`],
          ].map(([k, v]) => (
            <div key={k} className="min-w-0 rounded-xl bg-surface-2 px-3 py-2">
              <dt className="truncate text-[11px] text-muted">{k}</dt>
              <dd className="m-0 truncate font-display text-xl font-light text-ink tabular">{v}</dd>
            </div>
          ))}
        </dl>
        {rows.length > 0 ? (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-[13px] tabular">
              <caption className="sr-only">Usage per task</caption>
              <thead className="text-xs text-muted">
                <tr className="border-b border-hairline">
                  <th scope="col" className="py-1.5 pr-2 font-medium">Task</th>
                  <th scope="col" className="px-2 py-1.5 text-right font-medium">Requests</th>
                  <th scope="col" className="px-2 py-1.5 text-right font-medium">Tokens in</th>
                  <th scope="col" className="px-2 py-1.5 text-right font-medium">Tokens out</th>
                  <th scope="col" className="hidden px-2 py-1.5 text-right font-medium sm:table-cell">Audio</th>
                  <th scope="col" className="py-1.5 pl-2 text-right font-medium">Cost</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((r) => (
                  <tr key={r.task} className="border-b border-hairline last:border-0">
                    <td className="py-1.5 pr-2 text-ink-2">{taskLabel(r.task)}</td>
                    <td className="px-2 py-1.5 text-right">{count(r.requests)}</td>
                    <td className="px-2 py-1.5 text-right">{r.input_tokens ? count(r.input_tokens) : '–'}</td>
                    <td className="px-2 py-1.5 text-right">{r.output_tokens ? count(r.output_tokens) : '–'}</td>
                    <td className="hidden px-2 py-1.5 text-right sm:table-cell">{r.audio_ms ? audioTime(r.audio_ms) : '–'}</td>
                    <td className="py-1.5 pl-2 text-right">{usd(r.cost_usd)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="text-sm text-muted">{calls.loading ? 'Loading…' : 'No provider calls recorded yet.'}</p>
        )}
        <div>
          <h3 className="mb-2 flex items-center gap-1.5 text-[13px] font-medium text-ink-2">
            <Lightning size={14} className="text-muted" aria-hidden /> Latency per task
          </h3>
          {latTasks.length ? (
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2 2xl:grid-cols-3">
              {latTasks.map((task) => (
                <LatencyCard key={task} task={task} l={latency![task]} />
              ))}
            </div>
          ) : (
            <p className="text-sm text-muted">{scope === 'live' ? 'No provider calls in this call yet.' : 'No provider calls recorded yet.'}</p>
          )}
        </div>
      </CardBody>
    </Card>
  );
}

function LatencyCard({ task, l }: { task: string; l: any }) {
  const tps = tokensPerSecond(l);
  const speed = realtimeSpeed(l);
  const cells: [string, string][] = [
    ['Average', ms(l.avg_ms)],
    ['p50', ms(l.p50_ms)],
    ['p95', ms(l.p95_ms)],
    ['First byte', ms(l.first_byte_ms)],
  ];
  if (tps !== null) cells.push(['Tokens / s', String(tps)]);
  if (speed !== null) cells.push(['Speed', `${speed.toFixed(1)}× real time`]);
  if (task === 'stt' && l.audio_ms) cells.push(['Per audio minute', ms(l.busy_ms / (l.audio_ms / 60_000))]);
  const groups: any[] = l.by_input ?? [];
  const top = Math.max(1, ...groups.map((g) => g.avg_ms));
  return (
    <div className="rounded-xl border border-hairline p-3">
      <div className="flex items-baseline justify-between gap-2">
        <span className="text-[13px] font-medium text-ink-2">{taskLabel(task)}</span>
        <span className="text-xs text-muted tabular">
          {count(l.requests)} request{l.requests === 1 ? '' : 's'}
        </span>
      </div>
      <dl className="mt-2 grid grid-cols-3 gap-x-3 gap-y-1.5">
        {cells.map(([k, v]) => (
          <div key={k} className="min-w-0">
            <dt className="truncate text-[11px] text-muted">{k}</dt>
            <dd className="m-0 truncate text-sm text-ink tabular">{v}</dd>
          </div>
        ))}
      </dl>
      {groups.length > 0 && (
        <figure className="m-0 mt-3" aria-label={`${taskLabel(task)} latency by input length: ${groups.map((g) => `${g.min_tokens}–${g.max_tokens} tokens ${ms(g.avg_ms)}`).join(', ')}`}>
          <figcaption className="mb-1 text-[11px] text-muted">By input length · tokens in → average (p95)</figcaption>
          <div className="grid grid-cols-1 items-end gap-1.5" style={{ gridTemplateColumns: `repeat(${groups.length}, minmax(0, 1fr))` }}>
            {groups.map((g, i) => (
              <div key={i} className="min-w-0 text-center" title={`${g.requests} requests · ${g.min_tokens}–${g.max_tokens} tokens · p95 ${ms(g.p95_ms)}`}>
                <div className="flex h-14 items-end justify-center rounded bg-surface-2">
                  <span className="w-3/5 rounded-t bg-[var(--chart-3)]" style={{ height: `${Math.max(6, (100 * g.avg_ms) / top)}%` }} />
                </div>
                <div className="mt-1 truncate text-[11px] text-ink-2 tabular">
                  {ms(g.avg_ms)} <span className="text-muted">({ms(g.p95_ms)})</span>
                </div>
                <div className="truncate text-[10px] text-muted tabular">
                  {g.min_tokens.toLocaleString()}–{g.max_tokens.toLocaleString()}
                </div>
              </div>
            ))}
          </div>
        </figure>
      )}
    </div>
  );
}
