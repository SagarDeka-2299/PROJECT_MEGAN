// Pieces the agent tabs share: editing one agent in the draft, its reset
// buttons (an agent's default is the first default agent's) and the
// variables its prompts may name.

import { ArrowCounterClockwise } from '@phosphor-icons/react';
import { IconButton } from '../../../../components/ui';
import type { AtItem } from '../../../../features/flows/at';
import { clone, draft, getPath, same, useSettings } from '../../draft';
import type { Agent } from './model';

/** Change agent `i` in the draft (`fn` gets the draft's copy, and the whole draft). */
export const editAgent = (i: number, fn: (a: Agent, cfg: any) => void) => draft.edit((c) => fn(c.agents[i], c));

/** The built-in default for an agent's field (`system_instruction`, `judge_prompts.complete`…). */
export const agentDefault = (base: any, rel: string) => getPath(base?.defaults?.agents?.[0], rel);

/** Back to the default for agent `i`'s field: shown only when it differs. */
export function AgentReset({ i, rel, label = 'Reset to default' }: { i: number; rel: string; label?: string }) {
  const { base, cfg } = useSettings();
  const def = agentDefault(base, rel);
  if (def === undefined || same(getPath(cfg.agents?.[i], rel), def)) return null;
  return <IconButton size="sm" label={label} icon={<ArrowCounterClockwise size={14} />} onClick={() => draft.setAt(`agents.${i}.${rel}`, clone(def))} />;
}

/** The variables an agent's prompts may name: vesperd's own, its own, and `extra` (filled during the call). */
export function agentVars(base: any, a: Agent, extra: [string, string][] = []): { items: AtItem[]; known: Set<string> } {
  const own = (a.variables || []).filter((v) => v.name);
  const items: AtItem[] = [
    ...(base.variables || []).map((v: any) => ({ name: v.name, about: v.about })),
    ...own.map((v) => ({ name: v.name, about: (v.value || '').slice(0, 70) || 'Its variable' })),
    ...(base.template_settings || []).map((v: any) => ({ name: v.name, about: v.about ?? '' })),
    ...extra.map(([name, about]) => ({ name, about })),
  ];
  return { items, known: new Set(items.map((x) => x.name)) };
}
