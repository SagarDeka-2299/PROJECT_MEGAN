// The agents a call can be (settings.agents), and the one picked for the
// next call (kept like the flow: `vesper-agent`).

import { useSyncExternalStore } from 'react';

const KEY = 'vesper-agent';

export interface AgentChoice {
  id: string;
  name: string;
  /** The flow its calls follow ('' : an open conversation). */
  flow: string;
}

/** The account's agents (vesperd makes one from the settings when none are saved). */
export function agentChoices(settings: any): AgentChoice[] {
  return (settings?.agents ?? []).filter((a: any) => a?.id).map((a: any) => ({ id: a.id, name: a.name || a.id, flow: a.flow || '' }));
}

const listeners = new Set<() => void>();
let picked = read();

function read(): string {
  try {
    return localStorage.getItem(KEY) || '';
  } catch {
    return '';
  }
}

/** Pick the agent the next calls are ('' : the first). */
export function pickAgent(id: string) {
  picked = id;
  try {
    if (id) localStorage.setItem(KEY, id);
    else localStorage.removeItem(KEY);
  } catch {
    /* not kept */
  }
  for (const l of listeners) l();
}

/** The picked agent's id, else the first agent's ('' when there are none). */
export function usePickedAgent(choices: AgentChoice[]): string {
  const id = useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => picked,
    () => picked,
  );
  return choices.some((c) => c.id === id) ? id : (choices[0]?.id ?? '');
}
