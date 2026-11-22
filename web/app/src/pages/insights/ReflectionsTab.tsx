// The reflection feed: one entry per reflected call, newest first, with
// "Reflect again" and "Re-analyse" for each.

import { ArrowsClockwise, Brain, CaretRight } from '@phosphor-icons/react';
import { useMemo, useState } from 'react';
import { Button, Card, CardBody, EmptyState, Skeleton, Switch } from '../../components/ui';
import { useControl, useLoad, useOnTopic, useRpc } from '../../features/insight/hooks';
import { ReflectionBody } from '../../features/insight/Reflection';
import { api } from '../../lib/api';
import { ago } from '../../lib/format';
import { navigate } from '../../lib/router';

export function ReflectionsTab() {
  const control = useControl();
  const list = useLoad(() => api.reflections(100), []);
  const decisions = useLoad(() => api.decisions({ limit: 500 }), []);
  useOnTopic('insight', () => {
    list.reload();
    decisions.reload();
  });
  const { busy, run } = useRpc();
  const [skipped, setSkipped] = useState(true);
  const byId = useMemo(() => new Map((decisions.data?.decisions ?? []).map((d) => [d.id, d])), [decisions.data]);
  const all = list.data?.reflections ?? [];
  const shown = skipped ? all : all.filter((r) => !r.skipped);

  if (list.loading && !list.data) return <Skeleton className="h-60" />;
  if (list.error && !list.data) return <p className="text-sm text-error">{list.error.message}</p>;
  if (!all.length)
    return (
      <Card>
        <EmptyState icon={<Brain size={32} />} title="No reflections yet">
          After a call is analysed, a quick triage decides whether it is worth a closer look; if so, the reflection agent studies it and decides what VESPER should do differently. Each one shows up here.
        </EmptyState>
      </Card>
    );

  return (
    <div className="grid grid-cols-1 gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-xs text-muted">
          {all.length} reflections · {all.filter((r) => r.skipped).length} skipped by triage
        </p>
        <Switch checked={skipped} onChange={setSkipped} label="Show skipped calls" className="items-center" />
      </div>
      <ol className="grid grid-cols-1 gap-3">
        {shown.map((r) => (
          <li key={r.call_id}>
            <Card>
              <CardBody className="grid grid-cols-1 gap-3 pt-3">
                <div className="flex flex-wrap items-center gap-2">
                  <button className="text-[13px] font-medium text-ink hover:underline" onClick={() => navigate('history', [r.call_id])} title="Open the call in History">
                    Call {String(r.call_id).slice(0, 8)} <CaretRight size={11} className="inline" aria-hidden />
                  </button>
                  <span className="text-xs text-muted" title={new Date(r.created_at_ms).toLocaleString()}>
                    reflected {ago(r.created_at_ms)}
                    {r.model && r.model !== 'none' ? ` · ${r.model}` : ''}
                  </span>
                  {control && (
                    <span className="ml-auto flex gap-1">
                      <Button size="sm" variant="ghost" icon={<Brain size={14} />} loading={busy === `reflect:${r.call_id}`} onClick={() => run('insight.reflect', { call_id: r.call_id }, 'Reflection queued', `reflect:${r.call_id}`)}>
                        Reflect again
                      </Button>
                      <Button size="sm" variant="ghost" icon={<ArrowsClockwise size={14} />} loading={busy === `reanalyze:${r.call_id}`} onClick={() => run('insight.reanalyze', { call_id: r.call_id }, 'Analysis queued', `reanalyze:${r.call_id}`)}>
                        Re-analyse
                      </Button>
                    </span>
                  )}
                </div>
                <ReflectionBody r={r} decisions={byId} />
              </CardBody>
            </Card>
          </li>
        ))}
      </ol>
    </div>
  );
}
