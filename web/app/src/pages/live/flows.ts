// The call flows a call can follow (settings.flows + the example), and the
// one picked for the next call (kept like the classic app: `vesper-flow`).

import { useSyncExternalStore } from 'react';

const KEY = 'vesper-flow';

export interface FlowChoice {
  name: string;
  label: string;
  def: any;
}

/** The flows the settings hold, the example first. */
export function flowChoices(settings: any): FlowChoice[] {
  const out: FlowChoice[] = [];
  const ex = settings?.flow_example;
  if (ex?.name) out.push({ name: ex.name, label: `${ex.name} (example)`, def: ex });
  for (const f of settings?.flows ?? []) if (f?.name && f.name !== ex?.name) out.push({ name: f.name, label: f.name, def: f });
  return out;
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

/** Pick the flow the next calls follow ('' : an open conversation). */
export function pickFlow(name: string) {
  picked = name;
  try {
    if (name) localStorage.setItem(KEY, name);
    else localStorage.removeItem(KEY);
  } catch {
    /* not kept */
  }
  for (const l of listeners) l();
}

/** The picked flow's name, '' when it is gone from the settings (or none was picked). */
export function usePickedFlow(choices: FlowChoice[]): string {
  const name = useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => picked,
    () => picked,
  );
  return choices.some((c) => c.name === name) ? name : '';
}
