// What the Tools pages keep outside the settings: each tool's test cases (vesperd
// keeps them next to the call data), the tool-making agent's chat, and tool
// actions (`tool_op`), all answered by `agent` frames. Ported from the classic
// toolOp, onToolOp, onToolTests, onAgent, testRun, testsWrite, testsSave.

import { useSyncExternalStore } from 'react';
import { connection } from '../../../../lib/connection';

/** One test case: arguments to call the tool with, and what it answered. */
export interface TestCase {
  why: string;
  args: Record<string, unknown>;
  output: string;
  status: '' | 'passed' | 'failed';
  /** Running now (not saved). */
  busy?: boolean;
}

/** One line of the tool agent's chat. */
export type ChatItem =
  | { kind: 'you'; text: string }
  | { kind: 'agent'; text: string; error?: boolean }
  | { kind: 'step'; say: string; action: string; name: string; result: string; failed: boolean };

export interface ToolsState {
  /** Test cases by tool name. */
  tests: Record<string, TestCase[]>;
  /** Tools whose cases are being written. */
  writing: Record<string, boolean>;
  chat: ChatItem[];
  /** The id of the message the agent is working on. */
  live: string | null;
  version: number;
}

const fresh = (): ToolsState => ({ tests: {}, writing: {}, chat: [], live: null, version: 0 });
let state: ToolsState = fresh();
const listeners = new Set<() => void>();
const ops = new Map<string, (text: string, failed: boolean) => void>();
const saveTimers = new Map<string, ReturnType<typeof setTimeout>>();
let nextId = 1;

function set(patch: Partial<ToolsState>) {
  state = { ...state, ...patch, version: state.version + 1 };
  for (const l of listeners) l();
}

/** What a step did, in words. */
export const STEP_WORDS: Record<string, string> = { list_tools: 'Listed the tools', test_tool: 'Tested', save_tool: 'Saved', delete_tool: 'Deleted', add_mcp_server: 'Added an MCP server' };

/** The chat as the messages the agent reads (the last 20). */
export const chatMessages = (chat: ChatItem[]) =>
  chat
    .filter((c): c is Extract<ChatItem, { kind: 'you' | 'agent' }> => c.kind !== 'step')
    .map((c) => ({ role: c.kind === 'you' ? 'user' : 'assistant', content: c.text }))
    .slice(-20);

/** An `agent` frame's news, applied to the state (pure; tool_op answers are not here). */
export function applyAgent(s: ToolsState, a: any): ToolsState {
  if (!a || a.provider_op || a.tool_op) return s;
  if (typeof a.tests === 'string') {
    const writing = { ...s.writing };
    if (a.writing) writing[a.tests] = true;
    else delete writing[a.tests];
    const tests = Array.isArray(a.cases) ? { ...s.tests, [a.tests]: a.cases } : s.tests;
    return { ...s, writing, tests };
  }
  if (!s.live || a.id !== s.live) return s;
  if (a.step) {
    const st = a.step;
    const step: ChatItem = { kind: 'step', say: st.say || STEP_WORDS[st.action] || st.action, action: st.action, name: st.input?.tool?.name || st.input?.name || st.input?.server?.name || '', result: String(st.result ?? ''), failed: !!st.failed };
    return { ...s, chat: [...s.chat, step] };
  }
  if (a.done) return { ...s, live: null, chat: [...s.chat, { kind: 'agent', text: a.reply || a.error || 'Done.', error: !!a.error }] };
  return s;
}

function onAgent(a: any) {
  if (a?.tool_op) {
    const done = ops.get(a.id);
    ops.delete(a.id);
    done?.(String(a.text ?? ''), !!a.failed);
    return;
  }
  if (typeof a?.tests === 'string' && a.error) connection.notify(`Test cases for ${a.tests}: ${a.error}`, 'error');
  const next = applyAgent(state, a);
  if (next !== state) set(next);
}

let wired = false;
function wire() {
  if (wired) return;
  wired = true;
  connection.onFrame('agent', (f: any) => onAgent(f.agent));
}

/**
 * Run a tool action (`act()` in vesperd's maker): resolves with its text and
 * whether it failed, or null when not connected (`quiet`: without a notice).
 */
export function toolOp(action: string, args: Record<string, unknown>, quiet = false): Promise<{ text: string; failed: boolean } | null> {
  wire();
  if (quiet && connection.state.status !== 'connected') return Promise.resolve(null);
  const id = `tool-${Date.now().toString(36)}-${nextId++}`;
  return new Promise((resolve) => {
    ops.set(id, (text, failed) => resolve({ text, failed }));
    if (!connection.send({ op: 'tool_op', id, action, args })) {
      ops.delete(id);
      resolve(null);
    }
  });
}

const plain = (cases: TestCase[]) => cases.map(({ busy: _b, ...c }) => c);

/** Keep `name`'s cases on vesperd (`later`: after a pause in typing). */
export function testsSave(name: string, later = false) {
  clearTimeout(saveTimers.get(name));
  saveTimers.delete(name);
  const go = () => void toolOp('tests_save', { name, cases: plain(state.tests[name] || []) }, true);
  if (later) saveTimers.set(name, setTimeout(go, 600));
  else go();
}

export const tools = {
  get: () => state,
  subscribe(l: () => void) {
    wire();
    listeners.add(l);
    return () => listeners.delete(l);
  },
  /** Every tool's cases, from vesperd. */
  async loadTests() {
    const r = await toolOp('tests_all', {}, true);
    if (!r || r.failed) return;
    try {
      set({ tests: JSON.parse(r.text) });
    } catch {
      /* not JSON: keep what we have */
    }
  },
  /** Change `name`'s cases: `fn` gets a copy to change; saved at once, later, or not. */
  editCases(name: string, fn: (cases: TestCase[]) => void, save: 'now' | 'later' | 'no' = 'now') {
    const cases = (state.tests[name] || []).map((c) => ({ ...c }));
    fn(cases);
    set({ tests: { ...state.tests, [name]: cases } });
    if (save !== 'no') testsSave(name, save === 'later');
  },
  /** A tool was renamed: its cases follow. */
  rename(from: string, to: string) {
    if (from === to || !state.tests[from]) return;
    const { [from]: cases, ...rest } = state.tests;
    set({ tests: { ...rest, [to]: cases } });
    testsSave(to);
    void toolOp('tests_save', { name: from, cases: [] }, true);
  },
  /** Call the tool with case `i`'s arguments, for real. */
  async run(t: any, i: number, server?: any) {
    const c = state.tests[t.name]?.[i];
    if (!c) return;
    tools.editCases(t.name, (cs) => (cs[i].busy = true), 'no');
    const r = await toolOp('test_tool', { tool: t, arguments: c.args || {}, server });
    tools.editCases(
      t.name,
      (cs) => {
        if (!cs[i]) return;
        cs[i].busy = false;
        if (r) Object.assign(cs[i], { output: r.text, status: r.failed ? 'failed' : 'passed' });
      },
      r ? 'now' : 'no',
    );
  },
  /** Ask vesperd to write (and run) cases from the tool's description and arguments. */
  async write(t: any) {
    set({ writing: { ...state.writing, [t.name]: true } });
    const r = await toolOp('tests_make', { tool: t });
    const writing = { ...state.writing };
    delete writing[t.name];
    if (r && !r.failed) {
      try {
        return set({ writing, tests: { ...state.tests, [t.name]: JSON.parse(r.text) } });
      } catch {
        /* fall through */
      }
    }
    if (r?.failed) connection.notify(r.text, 'error');
    set({ writing });
  },
  /** Send a message to the tool-making agent; false when it is busy or not connected. */
  ask(text: string) {
    wire();
    const t = text.trim();
    if (!t || state.live) return false;
    const id = `agent-${Date.now().toString(36)}-${nextId++}`;
    const chat: ChatItem[] = [...state.chat, { kind: 'you', text: t }];
    if (!connection.send({ op: 'agent_message', id, messages: chatMessages(chat) })) return false;
    set({ chat, live: id });
    return true;
  },
  /** Start the chat over. */
  clearChat() {
    set({ chat: [], live: null });
  },
  /** For tests: start over. */
  _reset() {
    state = fresh();
    ops.clear();
    for (const l of listeners) l();
  },
  /** For tests: handle an `agent` frame's payload. */
  _agent: (a: any) => onAgent(a),
};

/** Read the Tools state (re-renders on every change). */
export function useTools<T>(selector: (s: ToolsState) => T): T {
  return useSyncExternalStore(
    tools.subscribe,
    () => selector(state),
    () => selector(state),
  );
}

/** A tool's cases in a word or three, and the badge tone. */
export function testSummary(cases: TestCase[] | undefined, writing?: boolean): { tone: 'neutral' | 'success' | 'error' | 'info'; text: string } {
  const cs = cases || [];
  if (writing) return { tone: 'info', text: 'Writing tests…' };
  if (!cs.length) return { tone: 'neutral', text: 'No tests' };
  const bad = cs.filter((c) => c.status === 'failed').length;
  const ok = cs.filter((c) => c.status === 'passed').length;
  if (bad) return { tone: 'error', text: `${bad} of ${cs.length} failed` };
  return ok === cs.length ? { tone: 'success', text: `${ok} passed` } : { tone: 'neutral', text: `${ok} of ${cs.length} run` };
}
