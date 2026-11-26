// Agents: each its own prompts, models, flow and tools (settings.agents; classic
// agentsDraw, rulesOwn, ruleSet, agentLangs). Pure: every change mutates the
// draft it is given (call it inside `draft.edit`). `base` is what vesperd last
// sent: the providers, `task_routes` and the defaults.

import { clone } from '../../draft';
import { modelsOf, providerOf, type ModelKind, type ModelRow } from '../../models';

/** One model for a task: a provider, one of its keys ('' : its main one), a model and, for speaking, a voice. */
export interface Rule {
  provider: string;
  model: string;
  voice: string;
  key?: string;
}

/** An agent as vesperd sends it (`AgentDef`). */
export interface Agent {
  id: string;
  name: string;
  system_instruction: string;
  variables: { name: string; kind?: string; value: string }[];
  judge_prompts: Record<string, any>;
  /** Each task's rules, in order: the first is the main one, the rest are tried when the one before fails. */
  routes?: Record<string, Rule[]>;
  /** The languages its calls are heard in (`as-IN, en-IN`; empty: the account's). */
  language?: string;
  /** The flow its calls follow ('' : an open conversation). */
  flow: string;
  /** The account's tools it may use, by name. */
  tools: string[];
}

/** The tasks an agent picks models for (vesperd's AGENT_TASKS). */
export const AGENT_TASKS = ['llm', 'stt', 'tts', 's1_turn', 's1_answer', 's1_resume', 's1_sound'] as const;
export type AgentTask = (typeof AGENT_TASKS)[number];

/** The list of models each task picks from. */
const TASK_KIND: Record<AgentTask, ModelKind> = { llm: 'llm', stt: 'stt', tts: 'tts', s1_turn: 'judge', s1_answer: 'judge', s1_resume: 'judge', s1_sound: 'judge' };

/** Quick picks for the languages an agent listens for. */
export const STT_LANGS: [string, string][] = [
  ['as-IN', 'Assamese'],
  ['en-IN', 'English (India)'],
  ['hi-IN', 'Hindi'],
  ['bn-IN', 'Bengali'],
  ['en-US', 'English (US)'],
];

/** The agents being edited (vesperd always sends at least one). */
export const agentsOf = (cfg: any): Agent[] => cfg?.agents ?? [];

/** The models a task may pick (System 1 hearing a sound also takes the fillers' own models). */
export function taskModels(base: any, cfg: any, task: AgentTask): ModelRow[] {
  const list = [...modelsOf(base, cfg, TASK_KIND[task]), ...(task === 's1_sound' ? modelsOf(base, cfg, 'fillers' as ModelKind) : [])];
  const seen = new Set<string>();
  return list.filter((m) => m.provider && m.id && !seen.has(`${m.provider}|${m.id}`) && !!seen.add(`${m.provider}|${m.id}`));
}

/** The providers with a key that serve a task's models. */
export const taskProviders = (base: any, cfg: any, task: AgentTask): string[] => [...new Set(taskModels(base, cfg, task).filter((m) => providerOf(base, m.provider)?.ready).map((m) => m.provider))];

/** The models a rule may pick on `provider`. */
export const ruleModels = (base: any, cfg: any, task: AgentTask, provider: string) => taskModels(base, cfg, task).filter((m) => m.provider === provider);

/** The voices chosen for a TTS model (Settings → Models): agents pick from these. */
export function modelVoices(base: any, cfg: any, provider: string, id: string): string[] {
  // The same model can be built in and added (with its voices): take every row's.
  const rows: any[] = modelsOf(base, cfg, 'tts').filter((x) => x.provider === provider && x.id === id);
  return [...new Set(rows.flatMap((m) => (m.voices?.length ? m.voices : [m.voice])).filter(Boolean))] as string[];
}

/** A voice's name, when vesperd knows it. */
export const voiceName = (cfg: any, provider: string, voice: string): string => cfg?.voice_info?.[`${provider}|${voice}`]?.name || voice;

/** The agent's rules for a task: its own, else what the account runs on. */
export const agentRules = (base: any, a: Agent, task: AgentTask): Rule[] => (a.routes?.[task]?.length ? a.routes[task] : (base?.task_routes?.[task] ?? []));

/** The agent's own list for a task (made from what it ran on, the first time it is changed). */
export function rulesOwn(base: any, a: Agent, task: AgentTask): Rule[] {
  a.routes ??= {};
  if (!a.routes[task]?.length) a.routes[task] = clone(base?.task_routes?.[task] ?? []);
  return a.routes[task];
}

/** Change one field of a rule; a new provider or model picks its first model, key and voice. */
export function ruleSet(base: any, cfg: any, a: Agent, task: AgentTask, i: number, field: keyof Rule, value: string) {
  const r = rulesOwn(base, a, task)[i];
  if (!r) return;
  r[field] = value;
  if (field === 'provider') {
    r.key = '';
    r.model = ruleModels(base, cfg, task, value)[0]?.id ?? '';
  }
  if ((field === 'provider' || field === 'model') && task === 'tts') r.voice = modelVoices(base, cfg, r.provider, r.model)[0] ?? '';
  if (!r.key) delete r.key;
}

/** Add a fallback: on the last rule's provider, a model not on the list yet. */
export function ruleAdd(base: any, cfg: any, a: Agent, task: AgentTask) {
  const list = rulesOwn(base, a, task);
  const last = list[list.length - 1];
  const provider = last?.provider || taskProviders(base, cfg, task)[0] || '';
  if (!provider) return;
  const models = ruleModels(base, cfg, task, provider);
  const model = (models.find((m) => !list.some((r) => r.provider === provider && r.model === m.id)) ?? models[0])?.id ?? '';
  list.push({ provider, model, voice: task === 'tts' ? last?.voice || modelVoices(base, cfg, provider, model)[0] || '' : '' });
}

/** Remove a rule (the last one stays: a task always has a model). */
export function ruleRemove(base: any, a: Agent, task: AgentTask, i: number) {
  const list = rulesOwn(base, a, task);
  if (list.length > 1) list.splice(i, 1);
}

/** Move a rule from one place to another (the first is the main one). */
export function ruleMove(base: any, a: Agent, task: AgentTask, from: number, to: number) {
  const list = rulesOwn(base, a, task);
  if (from === to || to < 0 || to >= list.length || !list[from]) return;
  list.splice(to, 0, list.splice(from, 1)[0]);
}

/** What is wrong with a rule, as vesperd would refuse it on save (null: nothing). */
export function ruleProblem(base: any, task: AgentTask, r: Rule): string | null {
  const p = providerOf(base, r.provider);
  if (!p) return `There is no provider named ${r.provider || '(none)'}`;
  if (!r.model?.trim()) return 'Choose a model';
  if (r.key && !(p.keys ?? []).includes(r.key)) return `${r.provider} has no key named ${r.key}`;
  if (task === 'tts' && !r.voice?.trim()) return 'Choose a voice';
  return null;
}

/** An agent's languages: its own, else what calls use now (the account's). */
export const agentLangs = (cfg: any, a: Agent): string[] =>
  (a.language || cfg?.stt?.language || '')
    .split(',')
    .map((x: string) => x.trim())
    .filter(Boolean);

/** Set the languages it listens for. */
export const setLangs = (a: Agent, langs: string[]) => {
  a.language = langs.join(', ');
};

const newId = (cfg: any) => {
  let id = `agent-${Date.now().toString(36)}`;
  for (let i = 2; agentsOf(cfg).some((a) => a.id === id); i++) id = `agent-${Date.now().toString(36)}-${i}`;
  return id;
};

const freeName = (cfg: any, stem: string, first?: number) => {
  const taken = (n: string) => agentsOf(cfg).some((a) => a.name === n);
  if (first == null && !taken(stem)) return stem;
  let n = first ?? 2;
  while (taken(`${stem} ${n}`)) n++;
  return `${stem} ${n}`;
};

/** A new agent from the defaults: the default prompts, what the account runs on, and every tool turned on. */
export function addAgent(base: any, cfg: any): Agent {
  const d = base?.defaults?.agents?.[0];
  const a: Agent = {
    id: newId(cfg),
    name: freeName(cfg, 'Agent', agentsOf(cfg).length + 1),
    system_instruction: d?.system_instruction ?? cfg.context?.system_instruction ?? '',
    variables: [],
    judge_prompts: clone(d?.judge_prompts ?? cfg.judge?.prompts ?? {}),
    routes: Object.fromEntries(Object.entries(clone(base?.task_routes ?? {}) as Record<string, Rule[]>).filter(([, r]) => r.length)),
    language: cfg.stt?.language ?? '',
    flow: '',
    tools: (cfg.tools ?? []).filter((t: any) => t.enabled).map((t: any) => t.name),
  };
  (cfg.agents ??= []).push(a);
  return a;
}

/** A copy of agent `id`, with a new id and name, placed after it. */
export function duplicateAgent(cfg: any, id: string): Agent | null {
  const all = agentsOf(cfg);
  const i = all.findIndex((a) => a.id === id);
  if (i < 0) return null;
  const a: Agent = { ...clone(all[i]), id: newId(cfg), name: freeName(cfg, `${all[i].name} copy`) };
  all.splice(i + 1, 0, a);
  return a;
}

/** Remove agent `id` (the last one stays: a call needs an agent). */
export function removeAgent(cfg: any, id: string): boolean {
  const all = agentsOf(cfg);
  if (all.length < 2) return false;
  const i = all.findIndex((a) => a.id === id);
  if (i < 0) return false;
  all.splice(i, 1);
  return true;
}

/** Add a tool to the agent's list (once). */
export const toolAdd = (a: Agent, name: string) => {
  if (name && !a.tools.includes(name)) a.tools.push(name);
};

/** What is wrong with an agent, as vesperd would refuse it on save. */
export function agentProblems(base: any, cfg: any, a: Agent): string[] {
  const out: string[] = [];
  if (!a.name.trim()) out.push('Give it a name');
  if (a.flow && a.flow !== base?.flow_example?.name && !(cfg.flows ?? []).some((f: any) => f.name === a.flow)) out.push(`There is no call flow named ${a.flow}`);
  for (const [task, rules] of Object.entries(a.routes ?? {}))
    rules.forEach((r, i) => {
      const p = ruleProblem(base, task as AgentTask, r);
      if (p) out.push(`${TASK_TITLES[task as AgentTask] ?? task}, ${i ? `fallback ${i}` : 'main'}: ${p}`);
    });
  return out;
}

/** Each task in words. */
export const TASK_TITLES: Record<AgentTask, string> = {
  llm: 'Model',
  stt: 'Hearing',
  tts: 'Speaking',
  s1_turn: 'At each pause',
  s1_answer: 'A saved answer',
  s1_resume: 'Paused mid-answer',
  s1_sound: 'A sound over VESPER',
};
