// Where the app is, kept in the address (#page/part/part…), so a reload or a
// shared link opens the same place. Compatible with the classic app's hashes
// (#live, #history/<call id>, #settings/<section>/<tab>).

import { useSyncExternalStore } from 'react';

export const PAGES = ['live', 'history', 'analytics', 'insights', 'settings'] as const;
export type Page = (typeof PAGES)[number];

export interface Route {
  page: Page;
  /** The rest of the path (e.g. a call id, a settings section). */
  parts: string[];
}

export function parse(hash: string): Route {
  let [first, ...rest] = decodeURIComponent(hash.replace(/^#/, '')).split('/').filter(Boolean);
  // The classic app's old addresses.
  if (first === 'voices') [first, rest] = ['settings', ['voices']];
  if (first === 'config') [first, rest] = ['settings', ['tools']];
  const page = (PAGES as readonly string[]).includes(first) ? (first as Page) : 'live';
  return { page, parts: page === first ? rest : [] };
}

export function format(route: Route): string {
  return '#' + [route.page, ...route.parts].map(encodeURIComponent).join('/');
}

function read(): Route {
  return parse(typeof location === 'undefined' ? '' : location.hash);
}

let current = read();
const listeners = new Set<() => void>();

if (typeof window !== 'undefined') {
  window.addEventListener('hashchange', () => {
    current = read();
    for (const l of listeners) l();
  });
}

/** Go to `page` (and its parts). `replace`: without a new history entry. */
export function navigate(page: Page, parts: string[] = [], replace = false) {
  const next = format({ page, parts });
  if (next === location.hash) return;
  if (replace) history.replaceState(null, '', next);
  else history.pushState(null, '', next);
  current = read();
  for (const l of listeners) l();
}

export function useRoute(): Route {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => current,
    () => current,
  );
}
