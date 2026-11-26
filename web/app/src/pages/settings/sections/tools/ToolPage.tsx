// One tool, opened: its setup (by kind) and its test cases (classic ToolPage).

import { ArrowLeft, Info, ListChecks, SlidersHorizontal, Trash } from '@phosphor-icons/react';
import { useRef } from 'react';
import { Badge, Button, Card, CardBody, Field, IconButton, Input, Segmented, Switch, Tabs, Textarea } from '../../../../components/ui';
import { draft } from '../../draft';
import { Disclosure, SecretInput } from '../../parts';
import { CodeBox, GuidedCode } from './CodeEditor';
import { KindIcon } from './KindIcon';
import { TOOL_KINDS, isLegacy, paramsOf, paramsTo, switchKind, toolErrors, toolKind } from './model';
import { ParamRows } from './ParamRows';
import { tools as testsStore, useTools } from './store';
import { ToolTests } from './ToolTests';

/** Tool `i` of the draft, opened on `tab`. */
export function ToolPage({ cfg, i, tab, go }: { cfg: any; i: number; tab: 'setup' | 'tests'; go: (parts: string[]) => void }) {
  const all: any[] = cfg.tools;
  const t = all[i];
  const kind = toolKind(t);
  const mcp = kind === 'mcp';
  const params = paramsOf(t);
  const e = toolErrors(t, all, i);
  const server = mcp ? (cfg.mcp_servers || []).find((s: any) => s.name === t.server) : undefined;
  const serverIndex = mcp ? (cfg.mcp_servers || []).findIndex((s: any) => s.name === t.server) : -1;
  const count = useTools((s) => s.tests[t.name]?.length ?? 0);
  const was = useRef(t.name);
  const set = (k: string, v: unknown) => draft.edit((c) => (c.tools[i][k] = v));
  const remove = () => {
    draft.edit((c) => c.tools.splice(i, 1));
    go([]);
  };
  return (
    <div className="grid gap-4">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" icon={<ArrowLeft size={14} />} onClick={() => go([])}>
          All tools
        </Button>
        <span className="flex-1" />
        <Switch checked={!!t.enabled} onChange={(v) => set('enabled', v)} label={t.enabled ? 'On' : 'Off'} />
        <IconButton label={`Delete ${t.name || 'this tool'}`} icon={<Trash size={16} />} onClick={remove} />
      </div>
      <div className="flex items-start gap-3">
        <KindIcon kind={kind} big />
        <div className="grid min-w-0 flex-1 gap-1">
          {mcp ? (
            <h2 className="truncate font-mono text-lg text-ink">{t.name}</h2>
          ) : (
            <Field label={<span className="sr-only">Tool name</span>} error={e.name}>
              {(p) => (
                <Input
                  {...p}
                  spellCheck={false}
                  className="font-mono text-[15px]"
                  placeholder="tool_name"
                  value={t.name}
                  onFocus={() => (was.current = t.name)}
                  onChange={(ev) => set('name', ev.target.value.replace(/\s/g, '_'))}
                  onBlur={() => {
                    if (!e.name) testsStore.rename(was.current, t.name);
                  }}
                />
              )}
            </Field>
          )}
          <p className="text-xs text-muted">{mcp ? `From the MCP server ${t.server}, where it is ${t.mcp_tool}.` : TOOL_KINDS[kind].about}</p>
        </div>
      </div>
      <Tabs
        label="Tool"
        value={tab}
        onChange={(v) => go(['tool', String(i), ...(v === 'tests' ? ['tests'] : [])])}
        items={[
          { id: 'setup', label: 'Setup', icon: <SlidersHorizontal size={14} /> },
          { id: 'tests', label: count ? `Tests · ${count}` : 'Tests', icon: <ListChecks size={14} /> },
        ]}
      />
      {tab === 'tests' ? (
        <ToolTests t={t} params={params} server={server} />
      ) : (
        <Card>
          <CardBody className="grid gap-4 pt-4">
            {!mcp && (
              <div className="grid gap-1.5">
                <span className="text-[13px] font-medium text-ink-2">Kind</span>
                <Segmented
                  className="justify-self-start"
                  label="Kind"
                  value={kind as 'http' | 'code'}
                  onChange={(k) => draft.edit((c) => (c.tools[i] = switchKind(c.tools[i], k)))}
                  options={[
                    { value: 'http', label: 'API', hint: TOOL_KINDS.http.about },
                    { value: 'code', label: 'Code', hint: TOOL_KINDS.code.about },
                  ]}
                />
              </div>
            )}
            {mcp && serverIndex >= 0 && (
              <Button size="sm" variant="ghost" className="justify-self-start" onClick={() => go(['server', String(serverIndex)])}>
                Open the server {t.server}
              </Button>
            )}
            <Field label="When to use it, and what it returns" error={!mcp && (t.description || t.name) ? e.description : undefined}>
              {(p) => <Textarea {...p} rows={2} readOnly={mcp} value={t.description} placeholder="The LLM decides when to call it by this" onChange={(ev) => set('description', ev.target.value)} />}
            </Field>
            <div className="grid gap-1.5">
              <span className="text-[13px] font-medium text-ink-2">Arguments</span>
              {e.parameters && !mcp ? <p className="text-xs text-muted">Fix the JSON Schema below to edit them here.</p> : <ParamRows params={params} readOnly={mcp} onChange={(ps) => set('parameters', JSON.stringify(paramsTo(ps)))} />}
              {!mcp && (
                <Disclosure title="As JSON Schema" defaultOpen={!!e.parameters}>
                  <Field label="Arguments (JSON Schema)" hint='An object: {"type":"object","properties":{…},"required":[…]}' error={e.parameters}>
                    {(p) => <Textarea {...p} rows={4} spellCheck={false} className="font-mono text-[12.5px]" value={t.parameters} onChange={(ev) => set('parameters', ev.target.value)} />}
                  </Field>
                </Disclosure>
              )}
            </div>
            {kind === 'code' && (
              <div className="grid gap-1.5">
                <span className="text-[13px] font-medium text-ink-2">Code</span>
                {isLegacy(t) ? (
                  <>
                    <div className="flex flex-wrap items-start gap-2 rounded-xl bg-[color-mix(in_srgb,var(--warn)_12%,var(--surface))] p-3 text-[13px] text-ink-2">
                      <Info size={16} className="mt-0.5 shrink-0 text-warn" aria-hidden />
                      <span className="min-w-0 flex-1 basis-48">Written in Python, which VESPER no longer runs. Ask the tool agent to rewrite it in TypeScript, or start over below.</span>
                      <Button size="sm" onClick={() => draft.edit((c) => Object.assign(c.tools[i], { code: '', imports: '', body: 'result = undefined;' }))}>
                        Start over in TypeScript
                      </Button>
                    </div>
                    <CodeBox label="As written" value={t.code} start={1} />
                  </>
                ) : (
                  <GuidedCode t={t} error={e.body} onChange={(k, v) => set(k, v)} />
                )}
              </div>
            )}
            {kind === 'http' && (
              <>
                <div className="grid gap-1.5">
                  <span className="text-[13px] font-medium text-ink-2">Method</span>
                  <Segmented
                    className="justify-self-start"
                    label="Method"
                    value={t.method === 'GET' ? 'GET' : 'POST'}
                    onChange={(v) => set('method', v)}
                    options={[
                      { value: 'GET', label: 'GET', hint: 'Arguments as the query' },
                      { value: 'POST', label: 'POST', hint: 'Arguments as the JSON body' },
                    ]}
                  />
                </div>
                <Field label="URL" hint={t.method === 'GET' ? 'The arguments go in the query string.' : 'The arguments go as the JSON body.'} error={t.url ? e.url : undefined}>
                  {(p) => <Input {...p} type="url" spellCheck={false} placeholder="https://example.com/weather" value={t.url || ''} onChange={(ev) => set('url', ev.target.value)} />}
                </Field>
                <SecretInput label="Bearer token" saved={!!t.has_token} value={t.bearer_token || ''} onChange={(v) => set('bearer_token', v)} hint={t.has_token ? 'Saved. Type to replace it; leave empty to keep it.' : 'Optional. Sent as Authorization: Bearer …'} />
              </>
            )}
            {!mcp && (
              <div className="grid gap-1.5">
                <span className="text-[13px] font-medium text-ink-2">Answers</span>
                <Segmented
                  className="justify-self-start"
                  label="Answers"
                  value={t.background ? 'bg' : 'now'}
                  onChange={(v) => draft.edit((c) => Object.assign(c.tools[i], { background: v === 'bg', on_done: v === 'bg' ? c.tools[i].on_done || 'queue' : c.tools[i].on_done }))}
                  options={[
                    { value: 'now', label: 'At once' },
                    { value: 'bg', label: 'In the background' },
                  ]}
                />
                {t.background && <p className="text-xs text-muted">Long running: the caller hears it’s on its way (a task id); the result arrives later as an event.</p>}
              </div>
            )}
            {t.background && !mcp && (
              <div className="grid gap-1.5">
                <span className="text-[13px] font-medium text-ink-2">When it is done</span>
                <Segmented
                  className="justify-self-start"
                  label="When it is done"
                  value={t.on_done === 'interrupt' ? 'interrupt' : 'queue'}
                  onChange={(v) => set('on_done', v)}
                  options={[
                    { value: 'queue', label: 'After the answer', hint: 'Queue it after the current answer' },
                    { value: 'interrupt', label: 'Interrupt', hint: 'Interrupt and say it now' },
                  ]}
                />
              </div>
            )}
            {kind === 'code' && (
              <Field label="Time limit (seconds)" hint={`Empty: ${t.background ? 600 : 30} seconds.`} className="max-w-48">
                {(p) => <Input {...p} type="number" min={0} inputMode="numeric" value={t.timeout_s || ''} placeholder={t.background ? '600' : '30'} onChange={(ev) => set('timeout_s', Math.max(0, parseInt(ev.target.value, 10) || 0))} />}
              </Field>
            )}
            {mcp && !server && <Badge tone="warn">Its server {t.server} is gone</Badge>}
          </CardBody>
        </Card>
      )}
    </div>
  );
}
