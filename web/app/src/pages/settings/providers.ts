// Providers from the web app: `provider_op` (a provider's model and voice
// lists, the setup agent) answered by `agent` frames, and the edits saved with
// a provider: its named keys, its models and a TTS model's voices. Ported from
// the classic provListFetch, voicesFetch, onProviderOp, modelVoicesSave and
// the key buttons.

import { useEffect, useState } from 'react';
import { connection } from '../../lib/connection';
import { draft } from './draft';
import { MODEL_BUILT_IN, modelsOf, providerOf, type ModelKind } from './models';

/** A model on a provider's own list. */
export interface ListedModel {
  id: string;
  name: string;
  price: string;
  voices: string[];
}

/** A voice on a provider's own list. */
export interface ListedVoice {
  id: string;
  name: string;
  about: string;
  language: string;
  gender: string;
  accent: string;
}

/** One step of the setup agent. */
export interface SetupStep {
  say: string;
  action: string;
  result: string;
  failed: boolean;
}

/** How a provider op ended. */
export interface OpDone {
  ok: boolean;
  error?: string;
  models?: ListedModel[];
  voices?: ListedVoice[];
  /** The setup agent's last word, and the provider it set up. */
  say?: string;
  provider?: string;
}

// ── provider_op ──

let next = 1;
const ops = new Map<string, { step?: (s: SetupStep) => void; done: (d: OpDone) => void }>();

/**
 * Route one `agent` frame to the op waiting for it: a `step` goes to its
 * listener, `done` ends it. True when the frame was a provider op's.
 */
export function onProviderFrame(a: any): boolean {
  if (!a?.provider_op) return false;
  const w = ops.get(String(a.id));
  if (!w) return false;
  if (a.step) w.step?.(a.step);
  if (a.done) {
    ops.delete(String(a.id));
    w.done({ ok: !!a.ok, error: a.error, models: a.models, voices: a.voices, say: a.say, provider: a.provider });
  }
  return true;
}

let wired = false;
function wire() {
  if (wired) return;
  wired = true;
  connection.onFrame('agent', (f) => onProviderFrame(f.agent));
}

/** Run `action` on vesperd (`list_models`, `list_voices`, `setup`); `onStep` hears the setup agent's steps. */
export function providerOp(action: string, args: Record<string, unknown>, onStep?: (s: SetupStep) => void, timeoutMs = 60_000): Promise<OpDone> {
  wire();
  const id = `prov${Date.now()}-${next++}`;
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      ops.delete(id);
      resolve({ ok: false, error: 'No answer from vesperd' });
    }, timeoutMs);
    ops.set(id, {
      step: onStep,
      done: (d) => {
        clearTimeout(timer);
        resolve(d);
      },
    });
    if (!connection.send({ op: 'provider_op', id, action, args })) {
      clearTimeout(timer);
      ops.delete(id);
      resolve({ ok: false, error: 'Not connected to vesperd' });
    }
  });
}

// ── Saving a provider ──

/**
 * Save an edit to provider `name` at once, outside the save bar (a model or
 * key added or removed, its connection), with any secret typed for it; `also`:
 * other sections saved with it. False when not connected.
 */
export function saveProvider(name: string, edit: Record<string, unknown>, also: Record<string, unknown> = {}): boolean {
  const typed = draft.get().cfg?.provider_edits?.[name];
  if (!draft.saveNow({ ...also, provider_edits: { [name]: { ...typed, ...edit } } })) return false;
  if (typed)
    draft.edit((c) => {
      delete c.provider_edits?.[name];
      if (c.provider_edits && !Object.keys(c.provider_edits).length) delete c.provider_edits;
    });
  return true;
}

// ── A provider's lists, fetched once and kept ──

/** A list being fetched, fetched, or failed. */
export interface ListState<T> {
  loading?: boolean;
  items?: T[];
  error?: string;
}

const lists = new Map<string, ListState<any>>();
const listeners = new Set<() => void>();
const tell = () => listeners.forEach((l) => l());

function fetchList(key: string, action: string, args: Record<string, unknown>, pick: (d: OpDone) => any[] | undefined, failed: string) {
  if (lists.get(key)?.loading) return;
  lists.set(key, { loading: true });
  tell();
  void providerOp(action, args).then((d) => {
    lists.set(key, d.ok ? { items: pick(d) || [] } : { error: d.error || failed });
    tell();
  });
}

/** Forget `provider`'s lists (its key or connection changed). */
export function forgetLists(provider: string) {
  for (const k of [...lists.keys()]) if (k.split('|')[1] === provider) lists.delete(k);
  tell();
}

function useList<T>(key: string, start: () => void, enabled: boolean): [ListState<T> | undefined, () => void] {
  const [, bump] = useState(0);
  useEffect(() => {
    const l = () => bump((x) => x + 1);
    listeners.add(l);
    return () => {
      listeners.delete(l);
    };
  }, []);
  useEffect(() => {
    if (enabled && !lists.has(key)) start();
  }, [key, enabled]); // eslint-disable-line react-hooks/exhaustive-deps
  const retry = () => {
    lists.delete(key);
    start();
  };
  return [enabled ? lists.get(key) : undefined, retry];
}

/** `provider`'s models for `task` from its own list (fetched when first asked), and a retry. */
export function useModelList(provider: string, task: ModelKind, enabled = true) {
  const key = `models|${provider}|${task}`;
  return useList<ListedModel>(key, () => fetchList(key, 'list_models', { provider, task }, (d) => d.models, 'Its list could not be fetched'), enabled);
}

/** `provider`'s voices from its own list (fetched when first asked), and a retry. */
export function useVoiceList(provider: string, enabled = true) {
  const key = `voices|${provider}`;
  return useList<ListedVoice>(key, () => fetchList(key, 'list_voices', { provider }, (d) => d.voices, 'Its voices could not be fetched'), enabled);
}

// ── Keys ──

/**
 * The `keys` edit for `p`: the saved keys by name alone (vesperd keeps their
 * secrets), less `remove`, plus `add` (the only one sent with its secret).
 */
export function keysEdit(p: any, add?: { name: string; key: string }, remove?: string): { name: string; key?: string }[] {
  const out: { name: string; key?: string }[] = (p?.keys || []).filter((n: string) => n !== remove).map((name: string) => ({ name }));
  if (add) out.push({ name: add.name.trim(), key: add.key.trim() });
  return out;
}

/** Why `name` can't be a new key's name on `p`, or null. */
export function keyNameError(p: any, name: string): string | null {
  const n = name.trim();
  if (!n) return 'Give the key a name';
  if (n.toLowerCase() === 'main' || (p?.keys || []).some((k: string) => k.toLowerCase() === n.toLowerCase())) return `There is already a key called ${n}`;
  return null;
}

// ── Who uses what ──

/** The model kind each agent task runs (classic RULE_KIND). */
export const TASK_KIND: Record<string, ModelKind | 'fillers'> = { llm: 'llm', stt: 'stt', tts: 'tts', s1_turn: 'judge', s1_answer: 'judge', s1_resume: 'judge', s1_sound: 'fillers' };

/** One route somewhere in the settings, and who it is for. */
export interface RouteUse {
  provider: string;
  model: string;
  key: string;
  kind: ModelKind | 'fillers';
  who: string;
}

/** Every route in the draft: the account's picks and fallbacks, and each agent's own rules. */
export function routesInUse(cfg: any): RouteUse[] {
  const out: RouteUse[] = [];
  const add = (r: any, kind: RouteUse['kind'], who: string) => r?.provider && out.push({ provider: r.provider, model: r.model || '', key: r.key || '', kind, who });
  for (const kind of ['stt', 'llm', 'tts', 'judge', 'cache'] as ModelKind[]) {
    add(cfg?.[kind], kind, 'Account');
    for (const f of cfg?.[kind]?.fallbacks || []) add(f, kind, 'Account');
  }
  if (cfg?.fillers?.model) add(cfg.fillers, 'fillers', 'Account');
  for (const f of cfg?.fillers?.fallbacks || []) add(f, 'fillers', 'Account');
  for (const r of [...(cfg?.judge?.answer || []), ...(cfg?.judge?.resume || [])]) add(r, 'judge', 'Account');
  for (const a of cfg?.agents || []) for (const [task, rs] of Object.entries(a.routes || {})) for (const r of rs as any[]) add(r, TASK_KIND[task] || 'llm', a.name || a.id);
  return out;
}

/** A task uses this provider (then it can't be removed). */
export const providerInUse = (cfg: any, name: string) => routesInUse(cfg).some((r) => r.provider === name);

/** A rule names this key of the provider (then it can't be removed). */
export const keyInUse = (cfg: any, name: string, key: string) => routesInUse(cfg).some((r) => r.provider === name && r.key === key);

/** Who uses a model, by name ('Account' for the account's own pick). */
export const modelUsers = (cfg: any, provider: string, kind: ModelKind, id: string) => [...new Set(routesInUse(cfg).filter((r) => r.provider === provider && r.model === id && (r.kind === kind || (kind === 'judge' && r.kind === 'fillers'))).map((r) => r.who))];

// ── A TTS model's voices ──

/** A voice's name as it was listed when picked, else its ID. */
export const voiceName = (cfg: any, provider: string, voice: string) => cfg?.voice_info?.[`${provider}|${voice}`]?.name || voice;

/** The voices chosen for a TTS model (agents pick from these): its `voices`, else the one it was added with. */
export function modelVoices(base: any, cfg: any, provider: string, id: string): string[] {
  const m: any = modelsOf(base, cfg, 'tts').find((x) => x.provider === provider && x.id === id);
  return [...new Set<string>([...(m?.voices || []), ...(m?.voices?.length ? [] : [m?.voice])].filter(Boolean))];
}

/**
 * `provider`'s models with TTS model `id` speaking `voices`. A built-in model
 * becomes an added one, to keep them.
 */
export function withVoices(base: any, provider: string, id: string, voices: string[]): any[] {
  const p = providerOf(base, provider);
  const models: any[] = p?.models || [];
  if (models.some((x) => x.kind === 'tts' && x.id === id)) return models.map((x) => (x.kind === 'tts' && x.id === id ? { ...x, voices, voice: voices.includes(x.voice) ? x.voice : voices[0] || '' } : x));
  const built = MODEL_BUILT_IN.tts?.find((x) => x.provider === provider && x.id === id);
  return [...models, { id, kind: 'tts', name: built?.name || id, price: '', voice: voices[0] || '', voices, first_ms: 0, streamed: true, note: built?.note || '' }];
}

/** Remember what a provider's list said of a voice (`voice_info`, which `@voice.*` reads), in `cfg`. */
export function rememberVoice(cfg: any, provider: string, v: ListedVoice) {
  const k = `${provider}|${v.id}`;
  cfg.voice_info ??= {};
  cfg.voice_info[k] = { ...(cfg.voice_info[k] || {}), name: v.name || v.id, gender: v.gender || '', language: v.language || '', accent: v.accent || '' };
}

/** The call's first language's voices first: the language to filter by, when the list has it. */
export function voiceLanguage(voices: ListedVoice[], callLanguage: string): string {
  const want = (callLanguage || '').split(',')[0].trim().toLowerCase().split('-')[0];
  return (want && voices.find((x) => x.language.toLowerCase().startsWith(want))?.language) || '';
}

/** A voice an agent speaks with, and which agents. */
export interface VoiceUse {
  provider: string;
  model: string;
  voice: string;
  agents: string[];
}

/**
 * The voices the agents speak with (each agent's speaking rules, else the
 * account's), once each (classic drawAgentVoices).
 */
export function voicesInUse(base: any, cfg: any): VoiceUse[] {
  const agents: any[] = cfg?.agents?.length ? cfg.agents : base?.agents?.length ? base.agents : [{ name: 'VESPER' }];
  const account: any[] = base?.task_routes?.tts?.length ? base.task_routes.tts : cfg?.tts?.provider ? [cfg.tts, ...(cfg.tts.fallbacks || [])] : [];
  const seen = new Map<string, VoiceUse>();
  for (const a of agents)
    for (const r of a.routes?.tts?.length ? a.routes.tts : account) {
      if (!r?.voice) continue;
      const k = `${r.provider}|${r.model}|${r.voice}`;
      if (!seen.has(k)) seen.set(k, { provider: r.provider, model: r.model, voice: r.voice, agents: [] });
      const v = seen.get(k)!;
      const who = a.name || a.id || 'VESPER';
      if (!v.agents.includes(who)) v.agents.push(who);
    }
  return [...seen.values()];
}

/** The phrases a voice says besides the account's (`voice_info`). */
export type PhraseKind = 'fillers' | 'repairs' | 'nudges';

/** A voice's own `kind` phrases, in `cfg` (made when missing, so they can be changed). */
export function ownPhrases(cfg: any, provider: string, voice: string, kind: PhraseKind): string[] {
  cfg.voice_info ??= {};
  const info = (cfg.voice_info[`${provider}|${voice}`] ??= { name: voice });
  return (info[kind] ??= []);
}
