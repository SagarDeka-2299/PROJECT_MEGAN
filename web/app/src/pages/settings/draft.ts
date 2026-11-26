// The settings being edited: what vesperd last sent (`base`) and the draft
// (`cfg`). Only what a person changes is sent back; secrets are write-only
// (an empty field keeps the saved one). Ported from the classic onSettings,
// setDirty, setBar, setSaveNow, markResets.

import { useSyncExternalStore } from 'react';
import { connection } from '../../lib/connection';

/** The config sections the web app edits and sends back. */
export const SET_SECTIONS = ['blueprint', 'context', 'vad', 'stt', 'judge', 'llm', 'tts', 'cache', 'fillers', 'tools', 'mcp_servers', 'modules', 'flows', 'insight', 'interop', 'telephony', 'agents', 'voice_info'] as const;
export type SectionKey = (typeof SET_SECTIONS)[number];

export const clone = <T>(o: T): T => (o === undefined ? o : JSON.parse(JSON.stringify(o)));
export const getPath = (o: any, p: string) => p.split('.').reduce((x, k) => x?.[k], o);
export function setPath(o: any, p: string, v: unknown) {
  const ks = p.split('.');
  const last = ks.pop()!;
  const at = ks.reduce((x, k) => (x[k] ??= {}), o);
  at[last] = v;
}
export const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** The sections whose draft differs from what is saved, and `provider_edits` when a secret was typed. */
export function changedSections(base: any, cfg: any): string[] {
  if (!base || !cfg) return [];
  const out: string[] = SET_SECTIONS.filter((k) => !same(cfg[k], base[k]));
  if (cfg.provider_edits && Object.keys(cfg.provider_edits).length) out.push('provider_edits');
  return out;
}

export const isDirty = (base: any, cfg: any) => changedSections(base, cfg).length > 0;

/** What `save_settings` carries: every section as edited, and the typed secrets. */
export function savePayload(cfg: any) {
  const out: Record<string, unknown> = Object.fromEntries(SET_SECTIONS.filter((k) => cfg[k] !== undefined).map((k) => [k, cfg[k]]));
  if (Array.isArray(cfg.mcp_servers)) out.mcp_servers = cfg.mcp_servers.map(serverPayload);
  if (cfg.provider_edits && Object.keys(cfg.provider_edits).length) out.provider_edits = cfg.provider_edits;
  return out;
}

/**
 * An MCP server as sent back: without what only says a secret is saved; an
 * empty token or environment keeps the saved one (like a tool's bearer token).
 */
export function serverPayload(s: any) {
  const { has_token: _t, has_env: _e, ...rest } = s;
  return { ...rest, token: (rest.token ?? '').trim(), env: Array.isArray(rest.env) ? rest.env : [] };
}

/** The value at `path` is the built-in default. */
export const isDefault = (base: any, cfg: any, path: string) => !base?.defaults || same(getPath(cfg, path), getPath(base.defaults, path));

/**
 * A typed provider secret or address, kept in `provider_edits` only while it
 * changes something: an empty key keeps the saved one, an address equal to the
 * saved one is no change.
 */
export function editProvider(cfg: any, base: any, name: string, field: 'api_key' | 'base_url', value: string) {
  const all = (cfg.provider_edits ??= {});
  const e = (all[name] ??= {});
  const saved = base?.providers?.find((p: any) => p.name === name);
  e[field] = value.trim();
  if (!e.api_key) delete e.api_key;
  if (!e.base_url || e.base_url === saved?.base_url) delete e.base_url;
  if (!Object.keys(e).length) delete all[name];
  if (!Object.keys(all).length) delete cfg.provider_edits;
}

export interface DraftState {
  base: any | null;
  cfg: any | null;
  saving: boolean;
  /** Bumped on every change (for selectors that read the draft as a whole). */
  version: number;
}

/**
 * New settings arrived: a clean draft follows them; an edited one stays (only
 * an immediate save — a model picked, a secret added — refreshes the rest).
 * Returns the next state and whether this answered a save.
 */
export function applySettings(state: DraftState, s: any, immediate = false): { state: DraftState; saved: boolean } {
  const edited = isDirty(state.base, state.cfg);
  const saved = state.saving;
  let cfg = state.cfg;
  if (!edited || saved) cfg = clone(s);
  else if (immediate) {
    // Keep the edits, but take what the immediate save changed.
    const next = clone(s);
    for (const k of SET_SECTIONS) if (!same(state.cfg[k], state.base[k])) next[k] = state.cfg[k];
    if (state.cfg.provider_edits) next.provider_edits = state.cfg.provider_edits;
    cfg = next;
  }
  return { state: { base: s, cfg, saving: false, version: state.version + 1 }, saved };
}

// ── The store ──

let state: DraftState = { base: null, cfg: null, saving: false, version: 0 };
let immediate = 0;
const listeners = new Set<() => void>();
const emit = () => {
  for (const l of listeners) l();
};
function set(next: Partial<DraftState>) {
  state = { ...state, ...next, version: state.version + 1 };
  emit();
}

function receive(s: any) {
  if (!s) return;
  const quick = immediate > 0;
  if (quick) immediate -= 1;
  const r = applySettings(state, s, quick);
  state = r.state;
  emit();
  if (r.saved) connection.notify('Saved. It applies from the next call', 'success');
}

let wired = false;
function wire() {
  if (wired) return;
  wired = true;
  connection.onFrame('settings', (f) => receive(f.settings));
  connection.onFrame('error', () => {
    if (state.saving || immediate) {
      immediate = 0;
      set({ saving: false });
    }
  });
  if (connection.state.settings && !state.base) receive(connection.state.settings);
}

export const draft = {
  get: () => state,
  subscribe(l: () => void) {
    wire();
    listeners.add(l);
    return () => listeners.delete(l);
  },
  /** Change the draft: `fn` gets a copy to mutate. */
  edit(fn: (cfg: any) => void) {
    if (!state.cfg) return;
    const cfg = clone(state.cfg);
    fn(cfg);
    set({ cfg });
  },
  setAt(path: string, value: unknown) {
    draft.edit((c) => setPath(c, path, value));
  },
  /** Back to the built-in default at `path` (in the draft). */
  reset(path: string) {
    if (!state.base) return;
    draft.setAt(path, clone(getPath(state.base.defaults, path)));
  },
  discard() {
    if (state.base) set({ cfg: clone(state.base) });
  },
  /** Every section but the tools, flows, agents and the agent access/phone sections back to the defaults (in the draft). */
  resetAll() {
    if (!state.base) return;
    draft.edit((c) => {
      for (const k of SET_SECTIONS) if (!['tools', 'mcp_servers', 'flows', 'interop', 'telephony', 'agents', 'voice_info'].includes(k) && state.base.defaults[k] !== undefined) c[k] = clone(state.base.defaults[k]);
    });
  },
  save() {
    if (!state.cfg) return;
    if (!connection.send({ op: 'save_settings', settings: savePayload(state.cfg) })) return;
    set({ saving: true });
  },
  /** Saved at once, outside the save bar (a model picked, a secret added or removed). */
  saveNow(settings: Record<string, unknown>) {
    if (!connection.send({ op: 'save_settings', settings })) return false;
    immediate += 1;
    return true;
  },
  /** For tests: start over. */
  _reset(next: Partial<DraftState> = {}) {
    state = { base: null, cfg: null, saving: false, version: 0, ...next };
    immediate = 0;
    emit();
  },
};

export function useDraft<T>(selector: (s: DraftState) => T): T {
  return useSyncExternalStore(
    draft.subscribe,
    () => selector(state),
    () => selector(state),
  );
}

/** The draft and what is saved (re-renders on every change). */
export function useSettings(): { base: any; cfg: any; saving: boolean } {
  useDraft((s) => s.version);
  return { base: state.base, cfg: state.cfg, saving: state.saving };
}
