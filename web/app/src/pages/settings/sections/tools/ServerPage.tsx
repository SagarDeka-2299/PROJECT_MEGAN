// One MCP server, opened: where it runs (a URL, or a command VESPER starts),
// its secrets (write-only), and its tools, found by connecting (classic ServerPage).

import { ArrowLeft, ArrowsClockwise, Trash } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, Card, CardBody, Field, IconButton, Input, Segmented, Switch, Textarea } from '../../../../components/ui';
import { draft } from '../../draft';
import { SecretInput } from '../../parts';
import { KindIcon } from './KindIcon';
import { serverErrors, toolsOfServer, withServerTools } from './model';
import { testSummary, toolOp, useTools } from './store';

const lines = (text: string) =>
  text
    .split('\n')
    .map((x) => x.trim())
    .filter(Boolean);

/** A list of lines typed in a box, taken when the box loses focus. */
function LinesBox({ label, hint, value, placeholder, onChange }: { label: string; hint?: string; value: string[]; placeholder?: string; onChange: (v: string[]) => void }) {
  const [text, setText] = useState<string | null>(null);
  return (
    <Field label={label} hint={hint}>
      {(p) => <Textarea {...p} rows={2} spellCheck={false} className="font-mono text-[12.5px]" placeholder={placeholder} value={text ?? value.join('\n')} onChange={(e) => setText(e.target.value)} onBlur={() => (text != null && onChange(lines(text)), setText(null))} />}
    </Field>
  );
}

function ServerTool({ t, onOpen }: { t: any; onOpen: () => void }) {
  const sum = useTools((s) => testSummary(s.tests[t.name], s.writing[t.name]).text);
  return (
    <button type="button" onClick={onOpen} className="grid min-w-0 gap-0.5 rounded-xl border border-hairline p-3 text-left transition-colors duration-150 hover:bg-surface-2">
      <b className="truncate font-mono text-[13px] font-medium text-ink">{t.mcp_tool}</b>
      <span className="line-clamp-2 text-xs text-muted">{t.description || 'No description.'}</span>
      <span className="text-xs text-muted-soft">
        {t.enabled ? '' : 'Off · '}
        {sum}
      </span>
    </button>
  );
}

/** MCP server `i` of the draft. */
export function ServerPage({ cfg, i, go }: { cfg: any; i: number; go: (parts: string[]) => void }) {
  const servers: any[] = cfg.mcp_servers || [];
  const s = servers[i];
  const [local, setLocal] = useState<boolean>(!!s.command);
  const [name, setName] = useState<string | null>(null);
  const [st, setSt] = useState<{ busy?: boolean; failed?: boolean; text?: string }>({});
  const mine = toolsOfServer(cfg.tools, s.name);
  const e = serverErrors(name == null ? s : { ...s, name }, servers, i);
  const set = (k: string, v: unknown) => draft.edit((c) => (c.mcp_servers[i][k] = v));
  const rename = () => {
    const to = (name ?? s.name).trim();
    setName(null);
    if (to === s.name || serverErrors({ ...s, name: to }, servers, i).name) return;
    draft.edit((c) => {
      for (const t of c.tools) if (t.kind === 'mcp' && t.server === s.name) t.server = to;
      c.mcp_servers[i].name = to;
    });
  };
  const remove = () => {
    draft.edit((c) => {
      c.mcp_servers.splice(i, 1);
      c.tools = c.tools.filter((t: any) => !(t.kind === 'mcp' && t.server === s.name));
    });
    go([]);
  };
  const connect = async () => {
    setSt({ busy: true });
    const r = await toolOp('mcp_tools', { server: s });
    if (!r) return setSt({});
    if (r.failed) return setSt({ failed: true, text: r.text });
    let found: any[] = [];
    try {
      found = JSON.parse(r.text);
    } catch {
      return setSt({ failed: true, text: 'It answered something that is not a list of tools.' });
    }
    draft.edit((c) => (c.tools = withServerTools(c.tools, s.name, found)));
    setSt({ text: `${found.length} tool${found.length === 1 ? '' : 's'} found. Save to keep them.` });
  };
  return (
    <div className="grid gap-4">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" icon={<ArrowLeft size={14} />} onClick={() => go([])}>
          All tools
        </Button>
        <span className="flex-1" />
        <Switch checked={!!s.enabled} onChange={(v) => set('enabled', v)} label={s.enabled ? 'On' : 'Off'} />
        <IconButton label={`Delete ${s.name}`} icon={<Trash size={16} />} onClick={remove} />
      </div>
      <div className="flex items-start gap-3">
        <KindIcon kind="mcp" big />
        <div className="grid min-w-0 flex-1 gap-1">
          <Field label={<span className="sr-only">Server name</span>} error={e.name}>
            {(p) => <Input {...p} spellCheck={false} className="font-mono text-[15px]" placeholder="server_name" value={name ?? s.name} onChange={(ev) => setName(ev.target.value.replace(/\s/g, '_'))} onBlur={rename} onKeyDown={(ev) => ev.key === 'Enter' && (ev.target as HTMLInputElement).blur()} />}
          </Field>
          <p className="text-xs text-muted">An MCP server: each of its tools becomes one of VESPER’s.{s.has_token || s.has_env ? ' Renaming it forgets its saved secrets: type them again.' : ''}</p>
        </div>
      </div>
      <Card>
        <CardBody className="grid gap-4 pt-4">
          <div className="grid gap-1.5">
            <span className="text-[13px] font-medium text-ink-2">Where it runs</span>
            <Segmented
              className="justify-self-start"
              label="Where it runs"
              value={local ? 'local' : 'remote'}
              onChange={(v) => {
                setLocal(v === 'local');
                draft.edit((c) => Object.assign(c.mcp_servers[i], v === 'local' ? { url: '' } : { command: '', args: [] }));
              }}
              options={[
                { value: 'remote', label: 'Remote', hint: 'A URL' },
                { value: 'local', label: 'Local', hint: 'A command VESPER starts' },
              ]}
            />
          </div>
          {local ? (
            <>
              <Field label="Command" error={e.where && !s.command ? e.where : undefined}>
                {(p) => <Input {...p} spellCheck={false} className="font-mono text-[13px]" placeholder="npx" value={s.command || ''} onChange={(ev) => set('command', ev.target.value)} />}
              </Field>
              <LinesBox label="Arguments, one per line" value={s.args || []} placeholder={'-y\n@modelcontextprotocol/server-everything'} onChange={(v) => set('args', v)} />
              <LinesBox label="Environment, KEY=VALUE per line" hint={s.has_env ? 'Saved. Type to replace it; leave empty to keep it.' : 'Optional. Kept secret.'} value={s.env || []} placeholder={s.has_env ? '••••••••' : 'API_KEY=…'} onChange={(v) => set('env', v)} />
            </>
          ) : (
            <>
              <Field label="Server URL" error={s.url ? e.url : e.where && !s.url ? e.where : undefined}>
                {(p) => <Input {...p} type="url" spellCheck={false} placeholder="https://example.com/mcp" value={s.url || ''} onChange={(ev) => set('url', ev.target.value)} />}
              </Field>
              <SecretInput label="Access token" saved={!!s.has_token} value={s.token || ''} onChange={(v) => set('token', v)} hint={s.has_token ? 'Saved. Type to replace it; leave empty to keep it.' : 'Optional. Sent as Authorization: Bearer …'} />
            </>
          )}
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" icon={<ArrowsClockwise size={14} />} loading={st.busy} disabled={!!e.where || !!e.url} onClick={connect}>
              {st.busy ? 'Connecting…' : mine.length ? 'Refresh its tools' : 'Connect and add its tools'}
            </Button>
            {st.text && <span className={st.failed ? 'text-xs text-error' : 'text-xs text-muted'}>{st.text}</span>}
          </div>
        </CardBody>
      </Card>
      {mine.length > 0 && (
        <section aria-label="Its tools" className="grid gap-2">
          <h3 className="flex items-center gap-2 text-[13px] font-medium text-ink-2">
            Its tools <Badge>{mine.length}</Badge>
          </h3>
          <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
            {mine.map(([t, j]) => (
              <ServerTool key={j} t={t} onOpen={() => go(['tool', String(j)])} />
            ))}
          </div>
        </section>
      )}
    </div>
  );
}
