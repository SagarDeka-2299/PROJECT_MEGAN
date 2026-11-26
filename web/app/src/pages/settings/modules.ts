// Modules: what each one gives prompts (`@voice.guide`, `@llm.model`…).
// VESPER fills the built-in values; properties have a kind and a default, and
// each option (a model, a voice, a flow, a tool) may set its own. These change
// a draft `cfg` in place (classic modWrite, modRename, data-modadd,
// data-moddel, data-modown, data-modkind).

import { VAR_BLANK } from '../../features/template/members';

/** The modules, in the order they are shown. */
export const MODULE_ORDER = ['voice', 'tts', 'llm', 'stt', 'judge', 'flow', 'tools'];
/** What each module is about, in words. */
export const MODULE_TITLES: Record<string, string> = { voice: "the agent's voice", tts: 'the text to speech model', llm: 'the LLM', stt: 'the transcriber', judge: 'System 1', flow: 'the call flow', tools: 'each tool' };

/** One property: its name, kind (`text` when empty) and default value (as text). */
export interface ModuleProp {
  name: string;
  kind?: string;
  value: string;
}

/** The modules the settings know, in order. */
export function moduleNames(base: any, cfg: any): string[] {
  const all = new Set([...Object.keys(base?.module_built_ins || {}), ...Object.keys(cfg?.modules || {})]);
  return [...MODULE_ORDER.filter((m) => all.has(m)), ...[...all].filter((m) => !MODULE_ORDER.includes(m)).sort()];
}

export const moduleProps = (cfg: any, mod: string): ModuleProp[] => cfg?.modules?.[mod]?.properties || [];

/** A list kept as JSON text, read back (anything else: empty). */
export function parseList(raw: string | undefined): unknown[] {
  try {
    const v = JSON.parse(raw || '[]');
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

/** A new text property, `property_<n>`. */
export function addProperty(cfg: any, mod: string) {
  const m = ((cfg.modules ??= {})[mod] ??= { properties: [], options: {} });
  m.properties ??= [];
  let n = m.properties.length;
  while (m.properties.some((p: ModuleProp) => p.name === `property_${n}`)) n++;
  m.properties.push({ name: `property_${n}`, kind: 'text', value: '' });
}

/** The options that set their own value of a property (a voice `model|voice` reads as its voice). */
export function propertyUsers(cfg: any, mod: string, prop: string): string[] {
  return Object.entries<any>(cfg?.modules?.[mod]?.options || {})
    .filter(([, o]) => prop in o)
    .map(([item]) => item.split('|').pop() || item);
}

/** Remove a property; returns why it can't be when an option still sets it. */
export function removeProperty(cfg: any, mod: string, i: number): string | null {
  const p = moduleProps(cfg, mod)[i];
  if (!p) return null;
  const users = propertyUsers(cfg, mod, p.name);
  if (users.length) return `${users.join(', ')} ${users.length === 1 ? 'sets' : 'set'} @${mod}.${p.name}: clear it there first`;
  cfg.modules[mod].properties.splice(i, 1);
  return null;
}

/** A property's kind changed: its value starts over, blank for that kind (text keeps its words). */
export function setKind(cfg: any, mod: string, i: number, kind: string) {
  const p = cfg.modules[mod].properties[i];
  p.kind = kind;
  p.value = kind === 'text' ? p.value : VAR_BLANK[kind];
}

/** A property's value: its default (no `item`), or an option's own. */
export function setValue(cfg: any, mod: string, prop: string, item: string, value: string) {
  const m = cfg.modules?.[mod];
  if (!m) return;
  if (!item) {
    const p = m.properties.find((x: ModuleProp) => x.name === prop);
    if (p) p.value = value;
  } else ((m.options ??= {})[item] ??= {})[prop] = value;
}

/** An option's own value of a property: set it (from the default), or clear it back to the default. */
export function toggleOwn(cfg: any, mod: string, prop: string, item: string) {
  const m = cfg.modules[mod];
  const o = ((m.options ??= {})[item] ??= {});
  if (prop in o) {
    delete o[prop];
    if (!Object.keys(o).length) delete m.options[item];
  } else o[prop] = m.properties.find((p: ModuleProp) => p.name === prop)?.value ?? '';
}

/**
 * Rename a property, and everywhere it is named (prompts, module values, flows,
 * agents). Returns why not (the name is built in or taken), or how many places changed.
 */
export function renameProperty(cfg: any, base: any, mod: string, i: number, raw: string): { error?: string; count: number } {
  const props = moduleProps(cfg, mod);
  const was = props[i]?.name;
  const to = raw.toLowerCase().replace(/[^a-z0-9_]/g, '');
  if (!was || !to || to === was) return { count: 0 };
  if (!/^[a-z]/.test(to)) return { error: 'A property’s name starts with a letter', count: 0 };
  if ((base?.module_built_ins?.[mod] || []).includes(to) || props.some((p, j) => j !== i && p.name === to)) return { error: `@${mod}.${to} is taken`, count: 0 };
  cfg.modules[mod].properties[i].name = to;
  Object.values<any>(cfg.modules[mod].options || {}).forEach((o) => {
    if (was in o) {
      o[to] = o[was];
      delete o[was];
    }
  });
  const re = new RegExp(`(^|[^A-Za-z0-9_.])(@?)${mod}\\.${was}(?![A-Za-z0-9_])`, 'g');
  let count = 0;
  for (const k of ['context', 'modules', 'flows', 'agents']) {
    if (cfg[k] === undefined) continue;
    const text = JSON.stringify(cfg[k]);
    const next = text.replace(re, (_m, pre, at) => {
      count++;
      return `${pre}${at}${mod}.${to}`;
    });
    if (next !== text) cfg[k] = JSON.parse(next);
  }
  return { count };
}

/** The option a module's own values are for right now (the model or voice in use), if it has one. */
export function currentItem(cfg: any, mod: string): string | null {
  if (mod === 'voice') return cfg?.tts?.model && cfg?.tts?.voice ? `${cfg.tts.model}|${cfg.tts.voice}` : null;
  if (mod === 'tts' || mod === 'llm' || mod === 'stt' || mod === 'judge') return cfg?.[mod]?.model || null;
  return null;
}

/** An option's name for people: a voice `model|voice` reads as "voice (model)". */
export const itemLabel = (item: string) => (item.includes('|') ? `${item.split('|').pop()} (${item.split('|')[0]})` : item);
