// An agent's Tools tab: which of the account's tools it may call, each
// removable, and a picker to add another (classic agentToolsTab).

import { Plug, Wrench, X } from '@phosphor-icons/react';
import { Badge, Button, Card, CardBody, Select } from '../../../../components/ui';
import { useSettings } from '../../draft';
import { CardHeader } from '../../parts';
import { toolAdd, type Agent } from './model';
import { editAgent } from './shared';

/** The tools agent `i` may use. */
export function ToolsTab({ i, a }: { i: number; a: Agent }) {
  const { cfg } = useSettings();
  const all: any[] = cfg.tools || [];
  const rest = all.filter((t) => !a.tools.includes(t.name));
  return (
    <Card>
      <CardHeader icon={<Wrench size={16} />} title="Tools" subtitle="What it can call during a call. Make tools in Settings → Tools." />
      <CardBody className="grid gap-3">
        {a.tools.length ? (
          <ul className="grid grid-cols-[repeat(auto-fill,minmax(240px,1fr))] gap-3" aria-label="Its tools">
            {a.tools.map((name) => {
              const t = all.find((x) => x.name === name);
              return (
                <li key={name} className="flex min-w-0 flex-col gap-1.5 rounded-2xl border border-hairline p-3.5">
                  <div className="flex items-center gap-2">
                    <span className="grid size-7 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent" aria-hidden>
                      <Plug size={14} />
                    </span>
                    <b className="min-w-0 flex-1 truncate font-mono text-[13px] font-medium text-ink">{name}</b>
                    {!t ? <Badge tone="error">Gone</Badge> : !t.enabled && <Badge tone="warn">Off</Badge>}
                  </div>
                  <p className="line-clamp-2 text-xs text-muted">{t ? t.description || 'No description yet.' : 'There is no tool by this name any more.'}</p>
                  <div className="mt-auto flex justify-end">
                    <Button size="sm" variant="ghost" icon={<X size={14} />} aria-label={`Remove ${name} from this agent`} onClick={() => editAgent(i, (x) => (x.tools = x.tools.filter((n) => n !== name)))}>
                      Remove
                    </Button>
                  </div>
                </li>
              );
            })}
          </ul>
        ) : (
          <p className="text-xs text-muted">{all.length ? 'No tools yet: add one below.' : 'No tools yet: make one in Settings → Tools.'}</p>
        )}
        {rest.length > 0 && (
          <label className="grid max-w-sm gap-1">
            <span className="text-[13px] font-medium text-ink-2">Add a tool</span>
            <Select value="" onChange={(e) => editAgent(i, (x) => toolAdd(x, e.target.value))}>
              <option value="">Choose a tool…</option>
              {rest.map((t) => (
                <option key={t.name} value={t.name}>
                  {t.name}
                  {t.enabled ? '' : ' (off)'}
                </option>
              ))}
            </Select>
          </label>
        )}
      </CardBody>
    </Card>
  );
}
