// Every tool (API, code, MCP) and MCP server as a tile; one opens to set it up
// and test it (classic ToolsGrid).

import { BracketsCurly, HardDrives, Hourglass, Play, Plug, Plus, Sparkle, Wrench } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, EmptyState, cn } from '../../../../components/ui';
import { draft } from '../../draft';
import { KindIcon } from './KindIcon';
import { TOOL_KINDS, newServer, newTool, paramLabel, paramsOf, toolKind, toolsOfServer } from './model';
import { testSummary, useTools } from './store';

type Filter = 'all' | 'http' | 'code' | 'mcp' | 'long';
const FILTERS: [Filter, string][] = [
  ['all', 'All'],
  ['http', 'API'],
  ['code', 'Code'],
  ['mcp', 'MCP'],
  ['long', 'Long running'],
];
const MATCH: Record<Filter, (t: any) => boolean> = {
  all: () => true,
  http: (t) => toolKind(t) === 'http',
  code: (t) => toolKind(t) === 'code',
  mcp: (t) => toolKind(t) === 'mcp',
  long: (t) => !!t.background,
};

function TestBadge({ name }: { name: string }) {
  const tone = useTools((s) => testSummary(s.tests[name], s.writing[name]).tone);
  const text = useTools((s) => testSummary(s.tests[name], s.writing[name]).text);
  return <Badge tone={tone}>{text}</Badge>;
}

function ToolTile({ t, onOpen, onTest }: { t: any; onOpen: () => void; onTest: () => void }) {
  const kind = toolKind(t);
  const params = paramsOf(t);
  return (
    <article className={cn('flex min-w-0 flex-col rounded-xl border border-hairline bg-surface', !t.enabled && 'opacity-70')}>
      <button type="button" aria-label={`Open ${t.name || 'unnamed tool'}`} onClick={onOpen} className="grid min-w-0 flex-1 content-start gap-2 rounded-t-xl p-3 text-left transition-colors duration-150 hover:bg-surface-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <KindIcon kind={kind} />
          <Badge>{TOOL_KINDS[kind].label}</Badge>
          {t.background && <Badge icon={<Hourglass size={12} />}>Long running</Badge>}
          {!t.enabled && <Badge tone="warn">Off</Badge>}
        </div>
        <b className="truncate font-mono text-[13px] font-medium text-ink">{t.name || 'unnamed'}</b>
        <span className="line-clamp-2 text-xs text-muted">{t.description || 'No description yet.'}</span>
        {params.length ? (
          <span className="flex flex-wrap gap-1">
            {params.slice(0, 5).map((p) => (
              <code key={p.name} title={paramLabel(p)} className="max-w-full truncate rounded-md bg-surface-2 px-1.5 py-0.5 font-mono text-[11px] text-ink-2">
                {p.name}
                {!p.required && '?'}
              </code>
            ))}
            {params.length > 5 && <code className="rounded-md bg-surface-2 px-1.5 py-0.5 font-mono text-[11px] text-muted">+{params.length - 5}</code>}
          </span>
        ) : (
          <span className="text-xs text-muted-soft">No arguments</span>
        )}
      </button>
      <div className="flex items-center gap-2 border-t border-hairline px-3 py-2">
        <TestBadge name={t.name} />
        <span className="flex-1" />
        <Button size="sm" variant="ghost" icon={<Play size={14} />} onClick={onTest}>
          Test
        </Button>
      </div>
    </article>
  );
}

function ServerTile({ s, count, onOpen }: { s: any; count: number; onOpen: () => void }) {
  return (
    <button type="button" aria-label={`Open server ${s.name}`} onClick={onOpen} className={cn('grid min-w-0 content-start gap-2 rounded-xl border border-hairline bg-surface p-3 text-left transition-colors duration-150 hover:bg-surface-2', !s.enabled && 'opacity-70')}>
      <div className="flex flex-wrap items-center gap-1.5">
        <KindIcon kind="mcp" />
        <Badge>{s.command ? 'Local server' : 'Remote server'}</Badge>
        {!s.enabled && <Badge tone="warn">Off</Badge>}
      </div>
      <b className="truncate font-mono text-[13px] font-medium text-ink">{s.name}</b>
      <span className="truncate text-xs text-muted">{s.command ? [s.command, ...(s.args || [])].join(' ') : s.url || 'Not set up yet'}</span>
      <span className="text-xs text-muted-soft">
        {count} tool{count === 1 ? '' : 's'}
      </span>
    </button>
  );
}

/** The tiles, the filters, and the ways to make a new tool. */
export function ToolsGrid({ cfg, go }: { cfg: any; go: (parts: string[]) => void }) {
  const [filter, setFilter] = useState<Filter>('all');
  const tools: any[] = cfg.tools;
  const servers: any[] = cfg.mcp_servers || [];
  const shown = tools.map((t, i) => [t, i] as const).filter(([t]) => MATCH[filter](t));
  const showServers = (filter === 'all' || filter === 'mcp') && servers.length > 0;
  const add = (kind: 'http' | 'code') => {
    draft.edit((c) => c.tools.push(newTool(kind, c.tools)));
    go(['tool', String(tools.length)]);
  };
  const addServer = () => {
    draft.edit((c) => (c.mcp_servers ??= []).push(newServer(c.mcp_servers)));
    go(['server', String(servers.length)]);
  };
  return (
    <div className="grid gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-[13px] font-medium text-ink-2">New:</span>
        <Button size="sm" variant="primary" icon={<BracketsCurly size={14} />} onClick={() => add('code')} title="TypeScript you write; type-checked, runs in a sandbox">
          Code
        </Button>
        <Button size="sm" icon={<Plug size={14} />} onClick={() => add('http')} title="Calls a web endpoint">
          API
        </Button>
        <Button size="sm" icon={<HardDrives size={14} />} onClick={addServer} title="Adds every tool of a server">
          MCP server
        </Button>
        <Button size="sm" variant="ghost" icon={<Sparkle size={14} />} onClick={() => go(['agent'])} title="Describe it; it writes and tests it">
          Ask the tool agent
        </Button>
      </div>
      <div role="group" aria-label="Show" className="flex flex-wrap gap-1.5">
        {FILTERS.map(([v, l]) => (
          <button
            key={v}
            type="button"
            aria-pressed={filter === v}
            onClick={() => setFilter(v)}
            className={cn('inline-flex h-7 items-center gap-1.5 rounded-full px-3 text-xs font-medium transition-colors duration-150', filter === v ? 'bg-ink-2 text-canvas' : 'bg-surface-2 text-muted hover:text-ink')}
          >
            {l}
            <span className="opacity-70">{v === 'all' ? tools.length : tools.filter(MATCH[v]).length}</span>
          </button>
        ))}
      </div>
      {showServers && (
        <section aria-label="MCP servers" className="grid gap-2">
          <h3 className="text-xs font-medium uppercase tracking-wide text-muted">MCP servers</h3>
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
            {servers.map((s, i) => (
              <ServerTile key={i} s={s} count={toolsOfServer(tools, s.name).length} onOpen={() => go(['server', String(i)])} />
            ))}
          </div>
        </section>
      )}
      <section aria-label="Tools" className="grid gap-2">
        {showServers && <h3 className="text-xs font-medium uppercase tracking-wide text-muted">Tools</h3>}
        {shown.length ? (
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
            {shown.map(([t, i]) => (
              <ToolTile key={i} t={t} onOpen={() => go(['tool', String(i)])} onTest={() => go(['tool', String(i), 'tests'])} />
            ))}
          </div>
        ) : (
          <EmptyState icon={<Wrench size={28} />} title={filter === 'all' ? 'No tools yet' : 'None of this kind'} action={<Button size="sm" icon={<Plus size={14} />} onClick={() => add('code')}>New code tool</Button>}>
            Make one above, or ask the tool agent to make it.
          </EmptyState>
        )}
      </section>
    </div>
  );
}
