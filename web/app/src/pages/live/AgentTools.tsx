import { Bell, Database, HandPalm, Lightning, Robot, Trash } from '@phosphor-icons/react';
import { useState, type FormEvent } from 'react';
import { Button, Card, CardBody, CardHeader, Input } from '../../components/ui';
import { connection, useConnection } from '../../lib/connection';
import { chimeBase64 } from '../../features/audio/dsp';

/** Steer the call as an external agent would: insert an event or words, a chime, cache an answer, interrupt. */
export function AgentTools() {
  const control = useConnection((s) => s.control);
  const active = useConnection((s) => s.call.active);
  const snap = useConnection((s) => s.snapshot);
  const [text, setText] = useState('');
  const [q, setQ] = useState('');
  const [a, setA] = useState('');
  const off = !control || !active;
  const minis: [string, string | number][] = [
    ['queued', snap?.agent?.queued ?? 0],
    ['delivered', snap?.agent?.delivered ?? 0],
    ['interrupts', snap?.agent?.interrupts ?? 0],
    ['cached', snap?.cache?.entries ?? 0],
    ['as-is · context', `${snap?.cache?.as_is ?? 0} · ${snap?.cache?.as_context ?? 0}`],
    ['fillers', snap?.counters?.fillers ?? 0],
  ];
  const insert = (op: 'insert_event' | 'insert_speech') => {
    const t = text.trim();
    if (!t) return connection.notify('Type the event or the words first', 'error');
    if (connection.send({ op, text: t })) setText('');
  };
  const cache = (e: FormEvent) => {
    e.preventDefault();
    if (!q.trim() || !a.trim()) return connection.notify('Give a question and its answer', 'error');
    if (connection.send({ op: 'cache_answer', question: q.trim(), answer: a.trim() })) {
      setQ('');
      setA('');
    }
  };
  return (
    <Card>
      <CardHeader icon={<Robot size={16} />} title="Agent tools" subtitle={control ? (active ? 'Control on' : 'Control on · no call') : 'Observe only'} />
      <CardBody className="grid gap-3">
        <dl className="grid grid-cols-3 gap-1.5">
          {minis.map(([k, v]) => (
            <div key={k} className="rounded-lg bg-surface-2 px-2 py-1.5">
              <dd className="font-mono text-[15px] text-ink tabular">{v}</dd>
              <dt className="truncate text-[11px] text-muted">{k}</dt>
            </div>
          ))}
        </dl>
        {control ? (
          <>
            <form
              className="grid gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                insert('insert_event');
              }}
            >
              <Input value={text} onChange={(e) => setText(e.target.value)} placeholder="An event, or words for VESPER to say" aria-label="Text for an event or speech" disabled={off} />
              <div className="flex flex-wrap gap-2">
                <Button type="submit" size="sm" variant="primary" icon={<Lightning size={14} />} disabled={off}>
                  Insert event
                </Button>
                <Button type="button" size="sm" disabled={off} onClick={() => insert('insert_speech')}>
                  Say it
                </Button>
              </div>
            </form>
            <form className="grid gap-2" onSubmit={cache}>
              <Input value={q} onChange={(e) => setQ(e.target.value)} placeholder="A question the caller may ask" aria-label="Question" disabled={off} />
              <Input value={a} onChange={(e) => setA(e.target.value)} placeholder="Its prepared answer" aria-label="Prepared answer" disabled={off} />
              <div className="flex flex-wrap gap-2">
                <Button type="submit" size="sm" variant="primary" icon={<Database size={14} />} disabled={off}>
                  Cache answer
                </Button>
                <Button type="button" size="sm" variant="ghost" icon={<Trash size={14} />} disabled={off} onClick={() => connection.send({ op: 'clear_cache' })}>
                  Clear cache
                </Button>
              </div>
            </form>
            <div className="flex flex-wrap gap-2 border-t border-hairline pt-3">
              <Button size="sm" icon={<HandPalm size={14} />} disabled={off} onClick={() => connection.send({ op: 'interrupt' })}>
                Interrupt VESPER
              </Button>
              <Button size="sm" icon={<Bell size={14} />} disabled={off} onClick={() => connection.send({ op: 'insert_sound', ...chimeBase64() })}>
                Play a chime
              </Button>
            </div>
            <p className="text-xs text-muted">Inserts wait for the current answer and never talk over the caller; interrupt first to take over now.</p>
          </>
        ) : (
          <p className="rounded-lg bg-surface-2 px-3 py-2 text-xs text-muted">Read-only: set [remote] control = true in vesperd’s config to steer calls from here.</p>
        )}
      </CardBody>
    </Card>
  );
}
