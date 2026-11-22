// The playbook: the notes VESPER follows in every call, how each has fared,
// and the exact text the LLM reads. Notes can be added, edited and reverted.

import { ArrowCounterClockwise, BookOpenText, CaretRight, GitMerge, PencilSimple, Plus } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, Card, CardBody, CardHeader, Dialog, EmptyState, Field, Select, Skeleton, Textarea } from '../../components/ui';
import { CATEGORIES, DecideDialog, PRIORITY_LABEL, verdictCounts } from '../../features/insight/decisions';
import { useControl, useLoad, useOnTopic, useRpc } from '../../features/insight/hooks';
import { api, type Decision } from '../../lib/api';
import { ago, words } from '../../lib/format';
import { navigate } from '../../lib/router';

const SOURCE_LABEL: Record<string, string> = { reflection: 'Reflection', consolidation: 'Consolidation', user: 'A person', agent: 'An agent' };

export function PlaybookTab() {
  const control = useControl();
  const book = useLoad(() => api.playbook(), []);
  const graph = useLoad(() => api.graph(500), []);
  useOnTopic('insight', () => {
    book.reload();
    graph.reload();
  });
  const { busy, run } = useRpc();
  const [editing, setEditing] = useState<Decision | null>(null);
  const [adding, setAdding] = useState(false);
  const [reverting, setReverting] = useState<Decision | null>(null);
  const counts = verdictCounts(graph.data?.evaluations ?? []);
  const notes = book.data?.notes ?? [];
  const reload = () => {
    book.reload();
    graph.reload();
  };

  return (
    <div className="grid grid-cols-1 gap-3 xl:grid-cols-[minmax(0,1fr)_minmax(0,24rem)]">
      <Card>
        <CardHeader
          icon={<BookOpenText size={15} />}
          title={`Active notes (${notes.length})`}
          subtitle="VESPER follows these in every call, most important first"
          actions={
            control && (
              <>
                <Button size="sm" variant="ghost" icon={<GitMerge size={14} />} loading={busy === 'insight.consolidate'} onClick={() => run('insight.consolidate', {}, 'Consolidation queued').then(reload)} title="Merge overlapping notes into fewer, clearer ones">
                  <span className="hidden sm:inline">Consolidate now</span>
                </Button>
                <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => setAdding(true)}>
                  Add note
                </Button>
              </>
            )
          }
        />
        <CardBody>
          {book.loading && !book.data ? (
            <div className="grid grid-cols-1 gap-2">
              <Skeleton className="h-20" />
              <Skeleton className="h-20" />
            </div>
          ) : book.error && !book.data ? (
            <p className="text-sm text-error">{book.error.message}</p>
          ) : notes.length === 0 ? (
            <EmptyState title="No notes yet">After each analysed call, reflection looks back on it and writes down what VESPER should do differently. Those notes collect here.</EmptyState>
          ) : (
            <ol className="grid grid-cols-1 gap-2">
              {notes.map((n, i) => {
                const c = counts.get(n.id);
                return (
                  <li key={n.id} className="grid grid-cols-1 gap-2 rounded-xl border border-hairline p-3 sm:grid-cols-[2rem_minmax(0,1fr)_auto]">
                    <span className="hidden font-display text-2xl font-light text-muted-soft tabular sm:block" aria-hidden>
                      {i + 1}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm leading-relaxed text-ink">{n.change?.note ?? n.title}</p>
                      <div className="mt-2 flex flex-wrap items-center gap-1.5 text-xs text-muted">
                        <Badge>{words(n.category)}</Badge>
                        <Badge tone={n.priority === 1 ? 'accent' : 'neutral'} title="Priority (high notes come first)">
                          {PRIORITY_LABEL[n.priority] ?? `P${n.priority}`} priority
                        </Badge>
                        <span title="Helped minus hurt over the calls that judged it" className="tabular">
                          Score <strong className={n.score > 0 ? 'text-success' : n.score < 0 ? 'text-error' : 'text-ink-2'}>{n.score > 0 ? `+${n.score}` : n.score}</strong>
                          {c ? ` · ${c.helped} helped, ${c.hurt} hurt` : ''} · {n.evaluations} call{n.evaluations === 1 ? '' : 's'} judged
                        </span>
                        <span>· {SOURCE_LABEL[n.source] ?? words(n.source)}</span>
                        <span title={new Date(n.updated_at_ms).toLocaleString()}>· {ago(n.updated_at_ms)}</span>
                        {n.call_id && (
                          <button className="text-accent hover:underline" onClick={() => navigate('history', [n.call_id!])}>
                            · from a call <CaretRight size={10} className="inline" aria-hidden />
                          </button>
                        )}
                      </div>
                      {n.rationale && <p className="mt-1.5 text-xs text-muted">Why: {n.rationale}</p>}
                    </div>
                    {control && (
                      <div className="flex items-start gap-1">
                        <Button size="sm" variant="ghost" icon={<PencilSimple size={14} />} onClick={() => setEditing(n)} aria-label={`Edit note ${i + 1}`}>
                          Edit
                        </Button>
                        <Button size="sm" variant="ghost" icon={<ArrowCounterClockwise size={14} />} onClick={() => setReverting(n)} aria-label={`Revert note ${i + 1}`}>
                          Revert
                        </Button>
                      </div>
                    )}
                  </li>
                );
              })}
            </ol>
          )}
        </CardBody>
      </Card>

      <Card className="self-start">
        <CardHeader title="What the LLM reads" subtitle="Added to the system prompt of every call" />
        <CardBody>
          {book.data?.prompt ? (
            <details>
              <summary className="text-[13px] text-accent">Show the exact prompt text ({book.data.prompt.length} characters)</summary>
              <pre className="mt-2 max-h-96 overflow-auto whitespace-pre-wrap rounded-xl bg-surface-2 p-3 font-mono text-xs leading-relaxed text-ink-2">{book.data.prompt}</pre>
            </details>
          ) : (
            <p className="text-sm text-muted">Nothing yet: with no active notes, the prompt is unchanged.</p>
          )}
          {!control && <p className="mt-3 text-xs text-muted">Read-only: set [remote] control = true in vesperd’s config to add, edit or revert notes from here.</p>}
        </CardBody>
      </Card>

      <NoteDialog
        open={adding || !!editing}
        note={editing}
        busy={busy === 'insight.note.add' || busy === 'insight.note.edit'}
        onClose={() => {
          setAdding(false);
          setEditing(null);
        }}
        onSave={async (v) => {
          const ok = editing ? await run('insight.note.edit', { id: editing.id, note: v.note, priority: v.priority }, 'Note saved') : await run('insight.note.add', v, 'Note added');
          if (ok !== undefined) {
            setAdding(false);
            setEditing(null);
            reload();
          }
        }}
      />
      <DecideDialog
        decision={reverting}
        action={reverting ? 'revert' : null}
        busy={busy === 'insight.decide'}
        onClose={() => setReverting(null)}
        onDecide={async (why) => {
          if (!reverting) return;
          await run('insight.decide', { id: reverting.id, action: 'revert', why }, 'Note reverted');
          setReverting(null);
          reload();
        }}
      />
    </div>
  );
}

export function NoteDialog({ open, note, busy, onClose, onSave }: { open: boolean; note: Decision | null; busy: boolean; onClose: () => void; onSave: (v: { note: string; category: string; priority: number; why: string }) => void }) {
  const [text, setText] = useState('');
  const [category, setCategory] = useState('other');
  const [priority, setPriority] = useState(2);
  const [why, setWhy] = useState('');
  const [shownFor, setShownFor] = useState<string | null>(null);
  // Fill the form when it opens (for a note being edited).
  const key = open ? (note?.id ?? 'new') : null;
  if (key !== shownFor) {
    setShownFor(key);
    setText(note?.change?.note ?? '');
    setCategory(note?.category ?? 'other');
    setPriority(note?.priority ?? 2);
    setWhy('');
  }
  const tooLong = text.length > 400;
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={note ? 'Edit note' : 'Add a note'}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" loading={busy} disabled={!text.trim() || tooLong} onClick={() => onSave({ note: text.trim(), category, priority, why: why.trim() })}>
            {note ? 'Save' : 'Add'}
          </Button>
        </>
      }
    >
      <div className="grid grid-cols-1 gap-3">
        <Field label="The note" hint="One short instruction VESPER can follow live, in general terms." error={tooLong ? 'Keep a note under 400 characters.' : undefined}>
          {(p) => <Textarea {...p} value={text} onChange={(e) => setText(e.target.value)} placeholder="When a caller sounds frustrated, acknowledge it in one short sentence before answering." />}
        </Field>
        <div className="grid grid-cols-2 gap-3">
          {!note && (
            <Field label="Category">
              {(p) => (
                <Select {...p} value={category} onChange={(e) => setCategory(e.target.value)}>
                  {CATEGORIES.map((c) => (
                    <option key={c} value={c}>
                      {words(c)}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          )}
          <Field label="Priority">
            {(p) => (
              <Select {...p} value={priority} onChange={(e) => setPriority(Number(e.target.value))}>
                {[1, 2, 3].map((v) => (
                  <option key={v} value={v}>
                    {PRIORITY_LABEL[v]}
                  </option>
                ))}
              </Select>
            )}
          </Field>
        </div>
        {!note && <Field label="Why (optional)">{(p) => <Textarea {...p} value={why} onChange={(e) => setWhy(e.target.value)} className="min-h-14" />}</Field>}
      </div>
    </Dialog>
  );
}
