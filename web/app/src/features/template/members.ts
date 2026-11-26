// What a prompt template can name, for its editor's suggestions (classic
// varNames, knownVars, tplTypeOf, atMembers, TPL_SNIPPETS): the variables, the
// modules (`@voice`, `@llm.model`…), and after `@name.` a value's fields and
// the methods of its type, from vesperd's template engine (src/template.rs).

import type { AtItem } from '../flows/at';

/** One method the template engine has: on a type (`text`, `list`… or `any`), its call, and what it does. */
export interface TplMethod {
  on: string;
  name: string;
  about: string;
}

/** What the suggestions know: the settings' module values and methods, and the prompt's own variables. */
export interface TplScope {
  /** `module_values`: each module's values now. */
  modules: Record<string, Record<string, unknown>>;
  /** `template_settings`: each module's name and what it holds. */
  settings: { name: string; about: string }[];
  /** `template_methods`. */
  methods: TplMethod[];
  /** vesperd's own variables (`settings.variables`). */
  builtIn: { name: string; about: string }[];
  /** The prompt's variables (`context.variables`): name, kind, value as text. */
  variables: { name: string; kind?: string; value?: string }[];
}

/** The kinds a variable or module property takes, in words. */
export const VAR_KINDS: [string, string][] = [
  ['text', 'Text'],
  ['number', 'Number'],
  ['boolean', 'Yes / no'],
  ['list', 'List'],
  ['map', 'Map'],
];
/** A blank value of each kind, as text. */
export const VAR_BLANK: Record<string, string> = { text: '', number: '0', boolean: 'false', list: '[]', map: '{}' };

/** `@now` is filled for each call; its fields are always these. */
const NOW_FIELDS = { name: 'now', guide: '', iso: '', date: '', time: '', weekday: '', timezone: '' };
/** Shown though not a setting: what was said earlier in the call. */
const VISIBLE: AtItem[] = [{ name: 'context', about: 'What was said earlier in the call' }];

/** Snippets offered right after `@`. */
export const TPL_SNIPPETS: AtItem[] = [{ name: 'if', snippet: '{@condition ? then : else}', about: 'If … else …: {@condition ? … : @another ? … : …}' }];

/** A scope from the settings (`base`) and the prompt's variables. */
export function tplScope(base: any, variables: any[] = []): TplScope {
  return { modules: base?.module_values || {}, settings: base?.template_settings || [], methods: base?.template_methods || [], builtIn: base?.variables || [], variables: variables || [] };
}

const kindLabel = (k?: string) => VAR_KINDS.find(([x]) => x === (k || 'text'))?.[1] || 'Text';

/** Everything a prompt may name, as suggestions: shown variables, the user's, then the modules. */
export function tplItems(s: TplScope): AtItem[] {
  const own = s.variables.filter((v) => v.name);
  return [
    ...VISIBLE.filter((x) => !own.some((v) => v.name === x.name)),
    ...own.map((v) => ({ name: v.name, about: `${kindLabel(v.kind)}: ${(v.value || '').slice(0, 60) || 'empty'}` })),
    ...s.settings.map((x) => ({ name: x.name, about: x.about })),
  ];
}

/** The names a prompt may use: vesperd's, the user's and the modules. */
export function tplKnown(s: TplScope): Set<string> {
  return new Set([...s.builtIn.map((x) => x.name), ...s.variables.map((v) => v.name), ...s.settings.map((x) => x.name), ...VISIBLE.map((x) => x.name)]);
}

const typeOfValue = (v: unknown): string => (Array.isArray(v) ? 'list' : typeof v === 'number' ? 'number' : typeof v === 'boolean' ? 'boolean' : v && typeof v === 'object' ? 'map' : typeof v === 'string' ? 'text' : 'any');

/** What `path` (`voice`, `menu.items`…) holds: its type, and the fields of a map. */
export function tplTypeOf(s: TplScope, path: string): { type: string; fields: string[] } {
  const [root, ...rest] = path.split('.');
  const mod = s.modules[root] || (root === 'now' ? NOW_FIELDS : null);
  if (mod) {
    if (!rest.length) return { type: 'map', fields: Object.keys(mod) };
    const v = (mod as any)[rest[0]];
    return { type: typeOfValue(v) === 'any' ? 'text' : typeOfValue(v), fields: v && typeof v === 'object' && !Array.isArray(v) ? Object.keys(v) : [] };
  }
  if (VISIBLE.some((x) => x.name === root)) return { type: rest.length ? 'any' : 'text', fields: [] };
  const v = s.variables.find((x) => x.name === root);
  if (!v) return { type: 'any', fields: [] };
  let value: any = null;
  try {
    value = v.kind === 'list' || v.kind === 'map' ? JSON.parse(v.value || 'null') : null;
  } catch {
    value = null;
  }
  for (const k of rest) value = value?.[k];
  const type = rest.length ? typeOfValue(value) : ({ number: 'number', boolean: 'boolean', list: 'list', map: 'map' } as Record<string, string>)[v.kind || ''] || 'text';
  return { type, fields: value && typeof value === 'object' && !Array.isArray(value) ? Object.keys(value) : [] };
}

/** The suggestions after `@base.`: its fields, then the methods of its type (any type's last). */
export function tplMembers(s: TplScope, typed: string): AtItem[] {
  const parts = typed.split('.');
  const prefix = parts.pop() || '';
  const base = parts.join('.');
  const t = tplTypeOf(s, base);
  const fields = t.fields.map((f) => ({ name: `${base}.${f}`, about: 'A field' }));
  const methods = s.methods
    .filter((m) => t.type === 'any' || m.on === 'any' || m.on === t.type)
    .sort((x, y) => Number(x.on === 'any') - Number(y.on === 'any'))
    .map((m) => ({ name: `${base}.${m.name === 'for_each(index, item){…}' ? 'for_each(i, item){ }' : m.name}`, about: `${m.about}${t.type === 'any' ? ` (${m.on})` : ''}` }));
  const seen = new Set<string>();
  return [...fields, ...methods].filter((x) => x.name.slice(base.length + 1).startsWith(prefix) && !seen.has(x.name) && !!seen.add(x.name));
}

/** The loop variables a text names in `.for_each(i, item)`: known inside it. */
export function tplLocals(text: string): Set<string> {
  return new Set([...text.matchAll(/\.for_each\(\s*@?(\w+)\s*(?:,\s*@?(\w+))?\s*\)/g)].flatMap((m) => [m[1], m[2]]).filter(Boolean));
}
