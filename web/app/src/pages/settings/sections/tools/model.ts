// Tools as data: the kinds, a tool's arguments as editable rows (JSON Schema ⇄
// rows), new tools, switching kind, and what is wrong with a tool or an MCP
// server. Ported from the classic paramOne, paramTo, toolsNew, toolErrors.

/** The kinds of tool the page makes (A2A agents have their own list). */
export type ToolKind = 'http' | 'code' | 'mcp';

/** Each kind in words. */
export const TOOL_KINDS: Record<ToolKind, { label: string; about: string }> = {
  http: { label: 'API', about: 'Calls a web endpoint' },
  code: { label: 'Code', about: 'TypeScript that runs in a sandbox (Deno)' },
  mcp: { label: 'MCP', about: 'A tool of an MCP server' },
};

/** A tool's kind (an empty kind is an HTTP tool). */
export const toolKind = (t: any): ToolKind => (t?.kind === 'code' || t?.kind === 'mcp' ? t.kind : 'http');

export type ParamType = 'string' | 'number' | 'integer' | 'boolean' | 'enum' | 'array' | 'object';

/** Each argument type in words. */
export const PARAM_TYPES: Record<ParamType, string> = {
  string: 'Text',
  number: 'Number',
  integer: 'Whole number',
  boolean: 'Yes / no',
  enum: 'One of',
  array: 'List',
  object: 'Object',
};

/** One argument, as a row to edit. */
export interface Param {
  name: string;
  type: ParamType;
  description: string;
  required: boolean;
  /** `enum`, or a list of `enum`: the choices. */
  choices?: string[];
  /** `array`: the type of each item. */
  item?: ParamType;
  /** `object`, or a list of objects: its fields. */
  fields?: Param[];
}

/** One JSON Schema property as a row. */
export function paramOne(name: string, p: any, required: boolean): Param {
  p = p || {};
  const t = Array.isArray(p.type) ? p.type.find((x: string) => x !== 'null') : p.type;
  const base = { name, description: p.description || '', required };
  if (p.enum) return { ...base, type: 'enum', choices: p.enum.map(String) };
  if (t === 'array') {
    const it = paramOne('', p.items, false);
    return { ...base, type: 'array', item: it.type, choices: it.choices || [], fields: it.fields || [] };
  }
  if (t === 'object') return { ...base, type: 'object', fields: paramsFrom(p) };
  return { ...base, type: t in PARAM_TYPES ? t : 'string' };
}

/** A JSON Schema object's properties as rows. */
export const paramsFrom = (s: any): Param[] => Object.entries(s?.properties || {}).map(([n, p]) => paramOne(n, p, (s.required || []).includes(n)));

/** A tool's arguments as rows (none when its schema does not parse). */
export function paramsOf(t: any): Param[] {
  try {
    return paramsFrom(typeof t.parameters === 'string' ? JSON.parse(t.parameters || '{}') : t.parameters);
  } catch {
    return [];
  }
}

/** One row as a JSON Schema property. */
export function paramTo(p: Param): any {
  const d = p.description ? { description: p.description } : {};
  if (p.type === 'enum') return { type: 'string', enum: p.choices || [], ...d };
  if (p.type === 'array') return { type: 'array', items: paramTo({ name: '', description: '', required: false, type: p.item || 'string', choices: p.choices, fields: p.fields }), ...d };
  if (p.type === 'object') return { ...paramsTo(p.fields || []), ...d };
  return { type: p.type, ...d };
}

/** Rows as a JSON Schema object (rows without a name are left out). */
export const paramsTo = (ps: Param[]) => ({
  type: 'object',
  properties: Object.fromEntries(ps.filter((p) => p.name).map((p) => [p.name, paramTo(p)])),
  required: ps.filter((p) => p.name && p.required).map((p) => p.name),
});

/** A row's type in words ("List of text"). */
export const paramLabel = (p: Param) => (p.type === 'array' ? `List of ${PARAM_TYPES[p.item || 'string'].toLowerCase()}` : PARAM_TYPES[p.type]);

/** A starting value for an argument in a test case. */
export const paramExample = (p: Param): unknown => ({ string: '', number: 0, integer: 0, boolean: false, enum: p.choices?.[0] ?? '', array: [], object: {} })[p.type];

/** `base`, or `base_2`, `base_3`… whichever no tool has. */
export function freeName(base: string, tools: any[]) {
  let n = base;
  for (let i = 2; tools.some((t) => t.name === n); i++) n = `${base}_${i}`;
  return n;
}

const CODE_BODY = 'const r = await fetch(`https://wttr.in/${encodeURIComponent(args.city)}?format=3`, { signal: AbortSignal.timeout(10_000) });\nresult = (await r.text()).trim();';

/** A new tool of `kind` (http or code), named so it is unique among `tools`. */
export function newTool(kind: 'http' | 'code', tools: any[]): any {
  if (kind === 'code')
    return {
      enabled: true,
      kind: 'code',
      name: freeName('weather', tools),
      description: 'The weather right now in a city',
      parameters: JSON.stringify(paramsTo([{ name: 'city', type: 'string', description: 'The city', required: true }])),
      code: '',
      imports: '',
      body: CODE_BODY,
      background: false,
      on_done: '',
      timeout_s: 0,
      method: 'POST',
      url: '',
      bearer_token: '',
    };
  return { enabled: true, kind: 'http', name: freeName('new_api', tools), description: '', parameters: '{"type":"object","properties":{},"required":[]}', url: '', method: 'GET', bearer_token: '', background: false, on_done: '' };
}

/** A new MCP server, named so it is unique among `servers`. */
export function newServer(servers: any[]): any {
  let n = servers.length + 1;
  while (servers.some((s) => s.name === `server_${n}`)) n++;
  return { enabled: true, name: `server_${n}`, url: '', token: '', command: '', args: [], env: [] };
}

/**
 * `t` as a tool of another kind (API ⇄ code): the name, description, arguments
 * and how it answers stay; what only the other kind uses is set up fresh.
 */
export function switchKind(t: any, kind: 'http' | 'code'): any {
  if (toolKind(t) === kind) return t;
  const keep = { enabled: t.enabled, name: t.name, description: t.description, parameters: t.parameters, background: !!t.background, on_done: t.on_done || '' };
  if (kind === 'code') return { ...keep, kind: 'code', code: '', imports: t.imports || '', body: t.body || 'result = undefined;', timeout_s: t.timeout_s || 0, method: 'POST', url: '', bearer_token: '' };
  return { ...keep, kind: 'http', url: t.url || '', method: t.method === 'POST' ? 'POST' : 'GET', bearer_token: '' };
}

/** What is wrong with a tool's arguments schema (JSON Schema text), if anything. */
export function schemaError(text: string): string | null {
  let v: any;
  try {
    v = JSON.parse(text);
  } catch (e) {
    return `Not valid JSON: ${(e as Error).message}`;
  }
  if (!v || typeof v !== 'object' || Array.isArray(v)) return 'The schema must be a JSON object';
  if (v.type !== 'object') return 'The arguments must be an object: "type": "object"';
  if (v.properties !== undefined && (typeof v.properties !== 'object' || Array.isArray(v.properties))) return '"properties" must be an object';
  if (v.required !== undefined && (!Array.isArray(v.required) || v.required.some((r: unknown) => typeof r !== 'string' || !(r in (v.properties || {}))))) return '"required" must list names from "properties"';
  return null;
}

/** A Python tool from before (written freely in `code`): VESPER no longer runs it. */
export const isLegacy = (t: any) => toolKind(t) === 'code' && !!(t.code || '').trim();

/** What is wrong with a tool, field by field (as vesperd checks it). */
export function toolErrors(t: any, all: any[], i: number): Record<string, string> {
  const e: Record<string, string> = {};
  const kind = toolKind(t);
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(t.name || '')) e.name = 'A name is 1 to 64 letters, digits, _ or -';
  else if (all.some((o, j) => j !== i && o.name === t.name)) e.name = 'Another tool has this name';
  if (!(t.description || '').trim()) e.description = 'Say when to use it: the LLM chooses by this';
  if (kind === 'http' && !/^https?:\/\/[^\s/]+/.test(t.url || '')) e.url = 'A URL starting with https:// (public internet addresses only)';
  if (kind === 'code' && !isLegacy(t) && !(t.body || '').includes('result')) e.body = 'The body must set result (what goes back)';
  if (kind === 'mcp' && (!(t.server || '').trim() || !(t.mcp_tool || '').trim())) e.server = 'An MCP tool needs its server and its name there';
  const s = schemaError(t.parameters ?? '');
  if (s) e.parameters = s;
  return e;
}

/** What is wrong with an MCP server, field by field. */
export function serverErrors(s: any, all: any[], i: number): Record<string, string> {
  const e: Record<string, string> = {};
  if (!/^[A-Za-z0-9_-]{1,40}$/.test(s.name || '')) e.name = 'A name is 1 to 40 letters, digits, _ or -';
  else if (all.some((o, j) => j !== i && o.name === s.name)) e.name = 'Another server has this name';
  const url = (s.url || '').trim();
  const command = (s.command || '').trim();
  if (url && command) e.where = 'A URL (remote) or a command (local), not both';
  else if (!url && !command) e.where = 'Give its URL, or the command that starts it';
  else if (url && !/^https?:\/\//.test(url)) e.url = 'The URL must start with https:// (or http://)';
  return e;
}

/** What is wrong with an agent VESPER may ask. */
export function peerErrors(p: any, all: any[], i: number): Record<string, string> {
  const e: Record<string, string> = {};
  if (!/^[A-Za-z0-9_-]{1,40}$/.test(p.name)) e.name = 'A name is 1 to 40 letters, digits, _ or -';
  else if (all.findIndex((o) => o.name === p.name) !== i) e.name = 'Another agent has this name';
  if (!/^https?:\/\//.test(p.url)) e.url = 'Its A2A endpoint, starting with https://';
  if (!p.description.trim()) e.description = 'Say when to ask it: the LLM chooses by this';
  return e;
}

/** The tools that come from MCP server `name`. */
export const toolsOfServer = (tools: any[], name: string) => tools.map((t, i) => [t, i] as const).filter(([t]) => t.kind === 'mcp' && t.server === name);

/**
 * The tools after (re)connecting to server `name`: its old tools replaced by
 * what it offers now (each keeps whether it was on).
 */
export function withServerTools(tools: any[], name: string, found: any[]): any[] {
  const old = tools.filter((t) => t.kind === 'mcp' && t.server === name);
  return tools.filter((t) => !(t.kind === 'mcp' && t.server === name)).concat(found.map((t) => ({ ...t, parameters: typeof t.parameters === 'string' ? t.parameters : JSON.stringify(t.parameters), enabled: old.find((o) => o.name === t.name)?.enabled ?? true })));
}
