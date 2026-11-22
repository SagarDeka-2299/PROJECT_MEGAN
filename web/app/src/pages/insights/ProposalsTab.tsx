// Decisions waiting for a person: notes (when reflection runs in review
// mode) and setting changes (always), each accepted or rejected with an
// optional reason.

import { CaretRight, Check, X } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, Card, CardBody, EmptyState, Skeleton } from '../../components/ui';
import { DecideDialog, decisionText, KIND_LABEL, KindIcon, settingChange, type DecideAction } from '../../features/insight/decisions';
import { useControl, useLoad, useOnTopic, useRpc } from '../../features/insight/hooks';
import { api, type Decision } from '../../lib/api';
import { ago, words } from '../../lib/format';
import { navigate } from '../../lib/router';

export function ProposalsTab() {
  const control = useControl();
  const list = useLoad(() => api.decisions({ status: 'proposed', limit: 200 }), []);
  useOnTopic('insight', list.reload);
  const { busy, run } = useRpc();
  const [pending, setPending] = useState<{ d: Decision; action: DecideAction } | null>(null);
  const items = list.data?.decisions ?? [];
  const settings = items.filter((d) => d.kind === 'setting');
  const notes = items.filter((d) => d.kind !== 'setting');

  if (list.loading && !list.data) return <Skeleton className="h-40" />;
  if (list.error && !list.data) return <p className="text-sm text-error">{list.error.message}</p>;
  if (!items.length)
    return (
      <Card>
        <EmptyState title="Nothing to review">Setting changes always wait here for a person. New notes wait here too when reflection runs in review mode ([insight] reflect = "review"); otherwise they go straight into the playbook.</EmptyState>
      </Card>
    );

  const group = (title: string, hint: string, ds: Decision[]) =>
    ds.length > 0 && (
      <section className="grid grid-cols-1 gap-2" aria-label={title}>
        <h2 className="flex items-baseline gap-2 text-[13px] font-medium text-ink-2">
          {title} <span className="text-xs font-normal text-muted">{hint}</span>
        </h2>
        {ds.map((d) => (
          <Card key={d.id}>
            <CardBody className="grid grid-cols-1 gap-3 pt-4 sm:grid-cols-[minmax(0,1fr)_auto]">
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-1.5">
                  <Badge tone="warn" icon={<KindIcon kind={d.kind} size={12} />}>
                    {KIND_LABEL[d.kind] ?? words(d.kind)}
                  </Badge>
                  <Badge>{words(d.category)}</Badge>
                  <span className="text-xs text-muted">{ago(d.created_at_ms)}</span>
                </div>
                <h3 className="mt-2 text-sm font-medium text-ink">{d.title}</h3>
                {d.kind === 'setting' ? (
                  <p className="mt-1 font-mono text-sm text-ink-2">
                    <span className="sr-only">Change </span>
                    {settingChange(d.change)}
                    <span className="ml-2 text-xs text-muted">({String(d.change?.path ?? '')})</span>
                  </p>
                ) : (
                  <p className="mt-1 text-sm text-ink-2">{decisionText(d)}</p>
                )}
                <p className="mt-1.5 text-xs text-muted">Why: {d.rationale}</p>
                {d.call_id && (
                  <button className="mt-1 text-xs text-accent hover:underline" onClick={() => navigate('history', [d.call_id!])}>
                    Open the call that prompted it <CaretRight size={10} className="inline" aria-hidden />
                  </button>
                )}
              </div>
              {control ? (
                <div className="flex items-start gap-1.5">
                  <Button size="sm" variant="primary" icon={<Check size={14} />} onClick={() => setPending({ d, action: 'accept' })}>
                    Accept
                  </Button>
                  <Button size="sm" variant="secondary" icon={<X size={14} />} onClick={() => setPending({ d, action: 'reject' })}>
                    Reject
                  </Button>
                </div>
              ) : (
                <p className="text-xs text-muted">Read-only (no control)</p>
              )}
            </CardBody>
          </Card>
        ))}
      </section>
    );

  return (
    <div className="grid grid-cols-1 gap-5">
      {group('Setting changes', 'Applied through the settings when accepted', settings)}
      {group('Notes', 'Join the playbook when accepted', notes)}
      <DecideDialog
        decision={pending?.d ?? null}
        action={pending?.action ?? null}
        busy={busy === 'insight.decide'}
        onClose={() => setPending(null)}
        onDecide={async (why) => {
          if (!pending) return;
          await run('insight.decide', { id: pending.d.id, action: pending.action, why }, pending.action === 'accept' ? 'Accepted' : 'Rejected');
          setPending(null);
          list.reload();
        }}
      />
    </div>
  );
}
