// The A2A agents VESPER can ask (`interop.peers`, each an `ask_<name>` tool).

import { Plus, Robot, Trash } from '@phosphor-icons/react';
import { Button, Card, CardBody, EmptyState, Field, IconButton, Input, Switch, Textarea } from '../../../../components/ui';
import { draft } from '../../draft';
import { CardHeader, SecretInput } from '../../parts';
import { KindIcon } from './KindIcon';
import { peerErrors } from './model';

/** The agents VESPER can ask, one card each. */
export function Peers({ cfg }: { cfg: any }) {
  const peers: any[] = cfg.interop.peers;
  const editPeer = (i: number, k: string, v: unknown) => draft.edit((c) => (c.interop.peers[i][k] = v));
  return (
    <Card>
      <CardHeader
        icon={<Robot size={16} />}
        title="Agents VESPER can ask"
        subtitle="Other agents over A2A (Agent2Agent). Each becomes a tool the LLM can call during a call: ask_<name>."
        actions={
          <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => draft.edit((c) => c.interop.peers.push({ enabled: true, name: '', url: '', description: '', bearer_token: '' }))}>
            Add an agent
          </Button>
        }
      />
      <CardBody className="grid gap-3">
        {!peers.length && <EmptyState icon={<Robot size={28} />} title="No agents yet">An A2A agent (Google ADK, LangGraph, CrewAI…) VESPER can hand a question to, mid-call.</EmptyState>}
        {peers.map((p, i) => {
          const e = peerErrors(p, peers, i);
          return (
            <section key={i} aria-label={p.name || `Agent ${i + 1}`} className="grid gap-3 rounded-xl border border-hairline p-3">
              <div className="flex items-center gap-2">
                <KindIcon kind="agent" />
                <span className="min-w-0 flex-1 truncate font-mono text-sm text-ink">{p.name ? `ask_${p.name}` : 'new agent'}</span>
                <Switch checked={!!p.enabled} onChange={(v) => editPeer(i, 'enabled', v)} label={<span className="sr-only">Let VESPER ask this agent</span>} />
                <IconButton label={`Delete ${p.name || 'this agent'}`} icon={<Trash size={14} />} onClick={() => draft.edit((c) => c.interop.peers.splice(i, 1))} />
              </div>
              <div className="grid gap-3 sm:grid-cols-2">
                <Field label="Name" hint={p.name ? `The LLM sees the tool ask_${p.name}.` : 'Letters, digits, _ or -.'} error={p.name ? e.name : undefined}>
                  {(f) => <Input {...f} spellCheck={false} className="font-mono text-[13px]" placeholder="calendar" value={p.name} onChange={(ev) => editPeer(i, 'name', ev.target.value)} />}
                </Field>
                <Field label="A2A endpoint" hint="Its JSON-RPC URL." error={p.url ? e.url : undefined}>
                  {(f) => <Input {...f} type="url" spellCheck={false} placeholder="https://agent.example.com/a2a" value={p.url} onChange={(ev) => editPeer(i, 'url', ev.target.value)} />}
                </Field>
              </div>
              <Field label="When to ask it" error={p.description || p.name ? e.description : undefined}>
                {(f) => <Textarea {...f} rows={2} value={p.description} onChange={(ev) => editPeer(i, 'description', ev.target.value)} placeholder="Questions about the caller’s bookings and free slots." />}
              </Field>
              <SecretInput label="Bearer token" saved={!!p.has_token} value={p.bearer_token || ''} onChange={(v) => editPeer(i, 'bearer_token', v)} hint={p.has_token ? 'Saved. Type to replace it; leave empty to keep it.' : 'Optional. Sent as Authorization: Bearer …'} />
            </section>
          );
        })}
      </CardBody>
    </Card>
  );
}
