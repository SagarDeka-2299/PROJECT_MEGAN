// Tools: HTTP endpoints the LLM can call during a reply (classic toolsForm),
// and the A2A agents VESPER can ask (`interop.peers`, each an `ask_<name>` tool).

import { Plug, Plus, Robot, Trash } from '@phosphor-icons/react';
import { Badge, Button, Card, CardBody, EmptyState, Field, IconButton, Input, Segmented, Switch, Textarea } from '../../../components/ui';
import { draft, useSettings } from '../draft';
import { CardHeader, SectionHead, SecretInput } from '../parts';

/** What is wrong with a tool's arguments schema (JSON Schema text), if anything. */
export function schemaError(text: string): string | null {
  let v: any;
  try {
    v = JSON.parse(text);
  } catch (e) {
    return `Not valid JSON: ${(e as Error).message}`;
  }
  if (!v || typeof v !== 'object' || Array.isArray(v)) return 'The schema must be a JSON object';
  if (v.type !== 'object') return 'The arguments must be an object: "type": "object"';
  if (v.properties !== undefined && (typeof v.properties !== 'object' || Array.isArray(v.properties))) return '"properties" must be an object';
  if (v.required !== undefined && (!Array.isArray(v.required) || v.required.some((r: unknown) => typeof r !== 'string' || !(r in (v.properties || {}))))) return '"required" must list names from "properties"';
  return null;
}

/** What is wrong with a tool, field by field. */
export function toolErrors(t: any, all: any[], i: number): Record<string, string> {
  const e: Record<string, string> = {};
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(t.name)) e.name = 'A name is 1 to 64 letters, digits, _ or -';
  else if (all.findIndex((o) => o.name === t.name) !== i) e.name = 'Another tool has this name';
  if (!t.description.trim()) e.description = 'Say when to use it: the LLM chooses by this';
  if (!/^https?:\/\/[^\s/]+/.test(t.url)) e.url = 'A URL starting with https:// (public internet addresses only)';
  const s = schemaError(t.parameters);
  if (s) e.parameters = s;
  return e;
}

/** What is wrong with an agent VESPER may ask. */
export function peerErrors(p: any, all: any[], i: number): Record<string, string> {
  const e: Record<string, string> = {};
  if (!/^[A-Za-z0-9_-]{1,40}$/.test(p.name)) e.name = 'A name is 1 to 40 letters, digits, _ or -';
  else if (all.findIndex((o) => o.name === p.name) !== i) e.name = 'Another agent has this name';
  if (!/^https?:\/\//.test(p.url)) e.url = 'Its A2A endpoint, starting with https://';
  if (!p.description.trim()) e.description = 'Say when to ask it: the LLM chooses by this';
  return e;
}

export default function ToolsSection() {
  const { cfg } = useSettings();
  const tools: any[] = cfg.tools;
  const peers: any[] = cfg.interop.peers;
  const editTool = (i: number, k: string, v: unknown) => draft.edit((c) => (c.tools[i][k] = v));
  const editPeer = (i: number, k: string, v: unknown) => draft.edit((c) => (c.interop.peers[i][k] = v));
  return (
    <>
      <SectionHead title="Tools">What VESPER can use during a reply: HTTP endpoints it calls, and other agents it asks.</SectionHead>
      <div className="grid gap-4">
        <Card>
          <CardHeader
            icon={<Plug size={16} />}
            title="HTTP tools"
            subtitle="Called by the LLM with JSON arguments; the reply goes back to it."
            actions={
              <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => draft.edit((c) => c.tools.push({ enabled: true, name: '', description: '', parameters: '{"type":"object","properties":{}}', url: '', method: 'POST', bearer_token: '' }))}>
                Add a tool
              </Button>
            }
          />
          <CardBody className="grid gap-3">
            {!tools.length && <EmptyState icon={<Plug size={28} />} title="No tools yet">An HTTP endpoint VESPER can call during a reply. Public internet addresses only.</EmptyState>}
            {tools.map((t, i) => {
              const e = toolErrors(t, tools, i);
              return (
                <section key={i} aria-label={t.name || `Tool ${i + 1}`} className="grid gap-3 rounded-xl border border-hairline p-3">
                  <div className="flex items-center gap-2">
                    <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent">
                      <Plug size={16} />
                    </span>
                    <span className="min-w-0 flex-1 truncate font-mono text-sm text-ink">{t.name || 'new tool'}</span>
                    {!t.enabled && <Badge>Off</Badge>}
                    <Switch checked={!!t.enabled} onChange={(v) => editTool(i, 'enabled', v)} label={<span className="sr-only">Use this tool</span>} />
                    <IconButton label={`Delete ${t.name || 'this tool'}`} icon={<Trash size={14} />} onClick={() => draft.edit((c) => c.tools.splice(i, 1))} />
                  </div>
                  <div className="grid gap-3 sm:grid-cols-2">
                    <Field label="Name" hint="What the LLM calls it." error={t.name ? e.name : undefined}>
                      {(p) => <Input {...p} spellCheck={false} className="font-mono text-[13px]" placeholder="get_weather" value={t.name} onChange={(ev) => editTool(i, 'name', ev.target.value)} />}
                    </Field>
                    <div className="grid gap-1.5">
                      <span className="text-[13px] font-medium text-ink-2">Method</span>
                      <Segmented label="Method" value={t.method} onChange={(v) => editTool(i, 'method', v)} options={[{ value: 'POST', label: 'POST', hint: 'Arguments as the JSON body' }, { value: 'GET', label: 'GET', hint: 'Arguments as the query' }]} />
                    </div>
                  </div>
                  <Field label="When to use it, and what it returns" error={t.description || t.name ? e.description : undefined}>
                    {(p) => <Textarea {...p} rows={2} value={t.description} onChange={(ev) => editTool(i, 'description', ev.target.value)} placeholder="Tomorrow’s weather for a city: temperature and rain." />}
                  </Field>
                  <Field label="URL" error={t.url ? e.url : undefined}>
                    {(p) => <Input {...p} type="url" spellCheck={false} placeholder="https://example.com/weather" value={t.url} onChange={(ev) => editTool(i, 'url', ev.target.value)} />}
                  </Field>
                  <Field label="Arguments (JSON Schema)" hint='An object, e.g. {"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}' error={e.parameters}>
                    {(p) => <Textarea {...p} rows={4} spellCheck={false} className="font-mono text-[12.5px]" value={t.parameters} onChange={(ev) => editTool(i, 'parameters', ev.target.value)} />}
                  </Field>
                  <SecretInput label="Bearer token" saved={!!t.has_token} value={t.bearer_token || ''} onChange={(v) => editTool(i, 'bearer_token', v)} hint={t.has_token ? 'Saved. Type to replace it; leave empty to keep it.' : 'Optional. Sent as Authorization: Bearer …'} />
                </section>
              );
            })}
          </CardBody>
        </Card>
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
                    <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent">
                      <Robot size={16} />
                    </span>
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
      </div>
    </>
  );
}
