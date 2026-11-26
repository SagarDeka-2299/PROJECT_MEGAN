// An agent's Flow tab: the flow its calls follow, picked from the account's
// flows as tiles (classic agentFlowTab, flowTileHtml).

import { ChatsCircle, CheckCircle, FlowArrow, LockSimple, PencilSimple, WarningCircle } from '@phosphor-icons/react';
import type { ReactNode } from 'react';
import { Badge, Card, CardBody, cn } from '../../../../components/ui';
import { clone, flowAll, flowProblems } from '../../../../features/flows/model';
import { navigate } from '../../../../lib/router';
import { useSettings } from '../../draft';
import { CardHeader } from '../../parts';
import type { Agent } from './model';
import { editAgent } from './shared';

/** The flow tiles for agent `i`. */
export function FlowTab({ i, a }: { i: number; a: Agent }) {
  const { base, cfg } = useSettings();
  const example = base.flow_example;
  const flows: any[] = [...(example ? [example] : []), ...(cfg.flows || [])];
  const pick = (name: string) => editAgent(i, (x) => (x.flow = name));
  return (
    <Card>
      <CardHeader icon={<FlowArrow size={16} />} title="Call flow" subtitle="What its calls follow. Make and edit flows in Settings → Call flows." />
      <CardBody>
        <div role="radiogroup" aria-label="Its call flow" className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
          <Tile on={!a.flow} title="Open conversation" about="No flow. It just talks." onPick={() => pick('')} icon={<ChatsCircle size={16} weight="fill" />} />
          {flows.map((f) => {
            const steps = flowAll(f).length;
            const fixes = flowProblems(clone(f), cfg.tools || []).length;
            const locked = f === example;
            return (
              <Tile
                key={locked ? '\u0000example' : f.name}
                on={a.flow === f.name}
                title={f.name}
                locked={locked}
                about={`${steps} ${steps === 1 ? 'step' : 'steps'} · ${(f.variables || []).length} ${(f.variables || []).length === 1 ? 'variable' : 'variables'}`}
                fixes={fixes}
                onPick={() => pick(f.name)}
                onOpen={() => navigate('settings', ['flow', locked ? 'example' : f.name])}
                icon={<FlowArrow size={16} weight="fill" />}
              />
            );
          })}
        </div>
      </CardBody>
    </Card>
  );
}

function Tile({ on, title, about, icon, locked, fixes = 0, onPick, onOpen }: { on: boolean; title: string; about: string; icon: ReactNode; locked?: boolean; fixes?: number; onPick: () => void; onOpen?: () => void }) {
  const blocked = fixes > 0 && !on;
  return (
    <article className={cn('flex min-w-0 flex-col overflow-hidden rounded-2xl border bg-surface', on ? 'border-accent shadow-[0_0_0_1px_var(--accent)]' : 'border-hairline')}>
      <button type="button" role="radio" aria-checked={on} disabled={blocked} onClick={onPick} className="flex flex-1 flex-col items-start gap-1 p-4 pb-3 text-left enabled:hover:bg-canvas-soft disabled:opacity-70">
        <i className="grid size-8 place-items-center rounded-full bg-voice-agent text-white not-italic" aria-hidden>
          {icon}
        </i>
        <b className="mt-2 flex max-w-full items-center gap-1.5 text-sm font-semibold text-ink">
          {locked && <LockSimple size={14} className="shrink-0 text-muted" aria-label="Built in" />}
          <span className="truncate">{title}</span>
        </b>
        <small className="text-[13px] text-muted">{about}</small>
      </button>
      <div className="flex flex-wrap items-center gap-2 px-4 pb-3.5">
        {on ? (
          <Badge tone="success" icon={<CheckCircle size={14} weight="fill" />}>
            Its flow
          </Badge>
        ) : fixes ? (
          <Badge tone="error" icon={<WarningCircle size={14} weight="fill" />}>{`${fixes} to fix`}</Badge>
        ) : null}
        {onOpen && (
          <button type="button" onClick={onOpen} aria-label={`Open ${title}`} className="ml-auto inline-flex h-7 items-center gap-1 rounded-full px-2.5 text-xs font-medium text-ink-2 hover:bg-surface-2">
            <PencilSimple size={14} />
            Open
          </button>
        )}
      </div>
    </article>
  );
}
