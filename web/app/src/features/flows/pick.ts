// Which flow the next call follows (none: an open conversation). Kept in this
// browser, under the classic app's key, so Live and Settings agree.

import { useSyncExternalStore } from 'react';

const KEY = 'vesper-flow';
let current = (() => {
  try {
    return localStorage.getItem(KEY) || '';
  } catch {
    return '';
  }
})();
const listeners = new Set<() => void>();

export function getFlowPick(): string {
  return current;
}

export function setFlowPick(name: string) {
  current = name;
  try {
    if (name) localStorage.setItem(KEY, name);
    else localStorage.removeItem(KEY);
  } catch {
    /* not kept */
  }
  for (const l of listeners) l();
}

/** The flow calls follow ('' for an open conversation). */
export function useFlowPick(): string {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => current,
    () => current,
  );
}
