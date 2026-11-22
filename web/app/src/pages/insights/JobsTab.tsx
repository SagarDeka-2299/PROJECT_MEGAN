// Background work (call analysis, reflection, consolidation…): counts by
// status and kind (live from the `jobs` topic), the job list with filters,
// retry for dead jobs and cancel for queued ones; `job` events patch the list.

import { ArrowClockwise, Prohibit } from '@phosphor-icons/react';
import { useEffect, useState } from 'react';
import { Badge, Button, Card, CardBody, CardHeader, EmptyState, Select, Skeleton, type Tone } from '../../components/ui';
import { useControl, useLoad, useOnTopic, useRpc } from '../../features/insight/hooks';
import { api, type Job } from '../../lib/api';
import { useTopic } from '../../lib/connection';
import { ago, count, ms, words } from '../../lib/format';
import { navigate } from '../../lib/router';

export const JOB_STATUSES = ['queued', 'running', 'done', 'dead', 'cancelled'] as const;
export const JOB_TONE: Record<string, Tone> = { queued: 'info', running: 'accent', done: 'success', dead: 'error', cancelled: 'neutral' };
const STATUS_HINT: Record<string, string> = { queued: 'waiting to run', running: 'in progress', done: 'finished', dead: 'failed every attempt', cancelled: 'cancelled before it ran' };

export interface JobStats {
  by_status: Record<string, number>;
  by_kind: Record<string, Record<string, number>>;
  oldest_due_ms: number | null;
}

/** A job's result in a few words. */
export function resultSummary(result: any): string {
  if (result === null || result === undefined) return '';
  if (typeof result !== 'object') return String(result);
  if (typeof result.summary === 'string' && result.summary) return result.summary;
  const parts: string[] = [];
  for (const [k, v] of Object.entries(result)) {
    if (parts.length >= 4) break;
    if (Array.isArray(v)) parts.push(`${words(k).toLowerCase()} ${v.length}`);
    else if (typeof v === 'number' || typeof v === 'boolean') parts.push(`${words(k).toLowerCase()} ${typeof v === 'number' ? (Number.isInteger(v) ? v : v.toFixed(2)) : v ? 'yes' : 'no'}`);
    else if (typeof v === 'string' && v.length < 60) parts.push(`${words(k).toLowerCase()} ${v}`);
  }
  return parts.join(' · ');
}

/** Apply a `job` event ({id, status, attempts, error}) to the list. */
export function patchJobs(jobs: Job[], ev: { id: number; status?: string; attempts?: number; error?: string | null } | undefined): Job[] {
  if (!ev || typeof ev.id !== 'number') return jobs;
  return jobs.map((j) => (j.id === ev.id ? { ...j, status: (ev.status as Job['status']) ?? j.status, attempts: ev.attempts ?? j.attempts, last_error: ev.error ?? j.last_error, updated_at_ms: Date.now() } : j));
}

export function JobsTab() {
  const control = useControl();
  const live = useTopic<JobStats>('jobs');
  const ev = useTopic<any>('job');
  const [status, setStatus] = useState('');
  const [kind, setKind] = useState('');
  const list = useLoad(() => api.jobs({ status: status || undefined, kind: kind || undefined, limit: 200 }), [status, kind]);
  const [jobs, setJobs] = useState<Job[]>([]);
  useEffect(() => setJobs(list.data?.jobs ?? []), [list.data]);
  useEffect(() => setJobs((js) => patchJobs(js, ev)), [ev]);
  // A new job, or one that moved out of the filter: fetch the list again.
  useOnTopic('job', list.reload, 1200);
  const { busy, run } = useRpc();
  const stats: JobStats | undefined = live ?? list.data?.stats;
  const kinds = Object.keys(stats?.by_kind ?? {}).sort();
  const now = Date.now();

  return (
    <div className="grid grid-cols-1 gap-3">
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5">
        {JOB_STATUSES.map((s) => (
          <button key={s} type="button" onClick={() => setStatus(status === s ? '' : s)} aria-pressed={status === s} className={`rounded-[var(--radius)] border bg-surface p-3 text-left transition-colors ${status === s ? 'border-accent' : 'border-hairline hover:border-hairline-strong'}`} title={`Show ${s} jobs (${STATUS_HINT[s]})`}>
            <Badge tone={JOB_TONE[s]} dot live={s === 'running' && !!stats?.by_status?.[s]}>
              {words(s)}
            </Badge>
            <p className="mt-2 font-display text-[28px] font-light leading-none text-ink tabular">{count(stats?.by_status?.[s] ?? 0)}</p>
            <p className="mt-1 text-[11px] text-muted">{STATUS_HINT[s]}</p>
          </button>
        ))}
      </div>

      {kinds.length > 0 && (
        <Card>
          <CardHeader title="By kind" subtitle={stats?.oldest_due_ms ? `The oldest waiting job became due ${ago(stats.oldest_due_ms)}` : 'Nothing waiting'} />
          <CardBody className="overflow-x-auto">
            <table className="w-full text-left text-[13px] tabular">
              <caption className="sr-only">Jobs by kind and status</caption>
              <thead className="text-xs text-muted">
                <tr className="border-b border-hairline">
                  <th scope="col" className="py-1.5 pr-2 font-medium">Kind</th>
                  {JOB_STATUSES.map((s) => (
                    <th key={s} scope="col" className="px-2 py-1.5 text-right font-medium">
                      {words(s)}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {kinds.map((k) => (
                  <tr key={k} className="border-b border-hairline last:border-0">
                    <th scope="row" className="py-1.5 pr-2 font-normal">
                      <button className="text-ink-2 hover:underline" onClick={() => setKind(kind === k ? '' : k)}>
                        {k}
                      </button>
                    </th>
                    {JOB_STATUSES.map((s) => (
                      <td key={s} className={`px-2 py-1.5 text-right ${stats!.by_kind[k][s] ? (s === 'dead' ? 'text-error' : 'text-body') : 'text-muted-soft'}`}>
                        {stats!.by_kind[k][s] ?? 0}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </CardBody>
        </Card>
      )}

      <Card>
        <CardHeader title="Jobs" subtitle="Newest first · updates live" />
        <CardBody className="grid grid-cols-1 gap-3">
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filters">
              <div className="w-36 shrink-0"><Select aria-label="Filter by status" value={status} onChange={(e) => setStatus(e.target.value)} className="h-8">
                <option value="">Any status</option>
                {JOB_STATUSES.map((s) => (
                  <option key={s} value={s}>
                    {words(s)}
                  </option>
                ))}
              </Select></div>
              <div className="w-48 shrink-0"><Select aria-label="Filter by kind" value={kind} onChange={(e) => setKind(e.target.value)} className="h-8">
                <option value="">Any kind</option>
                {kinds.map((k) => (
                  <option key={k} value={k}>
                    {k}
                  </option>
                ))}
              </Select></div>
            </div>

          {list.loading && !list.data ? (
            <Skeleton className="h-40" />
          ) : list.error && !list.data ? (
            <p className="text-sm text-error">{list.error.message}</p>
          ) : jobs.length === 0 ? (
            <EmptyState title="No jobs">{status || kind ? 'Nothing matches these filters.' : 'Background work (analysing a call, reflecting on it, consolidating the playbook) shows up here.'}</EmptyState>
          ) : (
            <ul className="grid grid-cols-1 divide-y divide-hairline">
              {jobs.map((j) => {
                const took = j.finished_at_ms ? j.finished_at_ms - j.created_at_ms : null;
                const callKey = /^[0-9a-f-]{8,}$/i.test(j.key) && j.kind.startsWith('insight.') && j.kind !== 'insight.consolidate';
                return (
                  <li key={j.id} className="grid grid-cols-1 gap-1 py-2.5 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-center">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2 text-[13px]">
                        <Badge tone={JOB_TONE[j.status] ?? 'neutral'} dot live={j.status === 'running'}>
                          {words(j.status)}
                        </Badge>
                        <span className="font-medium text-ink">{j.kind}</span>
                        {callKey ? (
                          <button className="font-mono text-xs text-accent hover:underline" onClick={() => navigate('history', [j.key])} title="Open the call">
                            {j.key.slice(0, 8)}
                          </button>
                        ) : (
                          <span className="font-mono text-xs text-muted">{j.key}</span>
                        )}
                        <span className="text-xs text-muted tabular">#{j.id}</span>
                      </div>
                      <p className="mt-0.5 flex flex-wrap gap-x-3 text-xs text-muted tabular">
                        <span>
                          attempt {j.attempts} of {j.max_attempts}
                        </span>
                        <span title={new Date(j.created_at_ms).toLocaleString()}>created {ago(j.created_at_ms)}</span>
                        {j.status === 'queued' && j.run_after_ms > now && <span>runs {ago(j.run_after_ms).replace(' ago', '')} from now</span>}
                        {took !== null && <span>took {ms(took)}</span>}
                        {j.result && <span className="text-body">{resultSummary(j.result)}</span>}
                      </p>
                      {j.last_error && <p className="mt-0.5 break-words font-mono text-xs text-error">{j.last_error}</p>}
                    </div>
                    {control && (j.status === 'dead' || j.status === 'cancelled' || j.status === 'queued') && (
                      <div className="flex gap-1">
                        {(j.status === 'dead' || j.status === 'cancelled') && (
                          <Button size="sm" variant="secondary" icon={<ArrowClockwise size={14} />} loading={busy === `retry:${j.id}`} onClick={() => run('jobs.retry', { id: j.id }, 'Job queued again', `retry:${j.id}`).then(list.reload)}>
                            Retry
                          </Button>
                        )}
                        {j.status === 'queued' && (
                          <Button size="sm" variant="ghost" icon={<Prohibit size={14} />} loading={busy === `cancel:${j.id}`} onClick={() => run('jobs.cancel', { id: j.id }, 'Job cancelled', `cancel:${j.id}`).then(list.reload)}>
                            Cancel
                          </Button>
                        )}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </CardBody>
      </Card>
    </div>
  );
}
