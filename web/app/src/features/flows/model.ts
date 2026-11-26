// A call flow (vesper::conversation::ConversationDef) as the editor and the
// state view see it: its elements, where each one leads, the checks the server
// runs (shown where they can be fixed), and a tidy left-to-right layout.
// Ported from the classic app (web/index.html: flowOuts, flowLinks,
// flowProblems, flowExprError, flowValueError, flowTypeProblem, flowTidy…).
// Everything here is pure: it takes the flow (and the tools) it works on.


export type FlowDef = any;
export type FlowElement = any;
export type FlowVar = any;
export type Kind = 'node' | 'branch' | 'fork' | 'gather' | 'ai' | 'func';

/** The four steps every flow has. */
export const FLOW_REQUIRED: Record<string, { title: string; color: string; icon: string; note: string }> = {
  acknowledge: { title: 'Greeting', color: '#6d28d9', icon: 'hand-waving', note: 'Every call starts here.' },
  off_topic: { title: 'Off topic', color: '#e07b0a', icon: 'signpost', note: 'When the caller strays. The call then goes back to where it was.' },
  on_failure: { title: 'Call failed', color: '#e11d48', icon: 'phone-x', note: 'The call failed or ran out of turns, and ends here.' },
  on_success: { title: 'Goal reached', color: '#0fa968', icon: 'flag-checkered', note: 'The goal was reached, and the call ends here.' },
};

/** The elements of a flow. A step talks; the others do their work silently. */
export const FLOW_KINDS: Record<Kind, { list: string; color: string; icon: string; add: string; about: string; base: string }> = {
  node: { list: 'nodes', color: '#2563eb', icon: 'chats-circle', add: 'Step', about: 'VESPER talks with the caller', base: 'new_step' },
  branch: { list: 'branches', color: '#d97706', icon: 'git-branch', add: 'Branch', about: 'Picks one way on, by values or by meaning', base: 'new_branch' },
  fork: { list: 'forks', color: '#0891b2', icon: 'arrows-split', add: 'Parallel work', about: 'Runs tools and prompts at once, in silence', base: 'parallel_work' },
  gather: { list: 'gathers', color: '#0d9488', icon: 'arrows-merge', add: 'Combine', about: 'Paths meet here. Can fill in text or calculate', base: 'combine_results' },
  ai: { list: 'ais', color: '#65a30d', icon: 'brain', add: 'AI call', about: 'Asks the AI model and saves its answer', base: 'ai_call' },
  func: { list: 'funcs', color: '#ea580c', icon: 'function', add: 'Function', about: 'Calls a tool, or fills in text or a number', base: 'function' },
};
export const FLOW_JOB = { color: '#c026d3', icon: 'gears', add: 'Job', about: 'One more thing parallel work runs at once' };
/** What parallel work runs, each at the same time as the others: an AI call is drawn as the AI node is. */
export const FLOW_JOBS = {
  ai: { color: '#65a30d', icon: 'brain', add: 'LLM call', about: 'The LLM or System 1, alongside the other jobs' },
  func: { color: '#ea580c', icon: 'function', add: 'Function', about: 'A tool or a calculation, alongside the other jobs' },
};
/** A job's kind: `ai`, `calc` or `tool` (older flows: a tool without a prompt is called directly). */
export const flowJobKind = (w: any): 'ai' | 'calc' | 'tool' => w.kind || (w.tool && !(w.prompt || '').trim() ? 'tool' : 'ai');
export const flowJobLook = (w: any) => (flowJobKind(w) === 'ai' ? FLOW_JOBS.ai : FLOW_JOBS.func);

/** The call's media a prompt can name (vesper::media::NAMES): name, what it holds, the model input it needs. */
export const FLOW_MEDIA: { name: string; about: string; input: string }[] = [
  { name: 'mic_turn', about: 'Your voice in your latest turn', input: 'audio' },
  { name: 'mic_10s', about: 'The last 10 seconds of your voice', input: 'audio' },
  { name: 'camera_now', about: "The camera's latest picture", input: 'image' },
  { name: 'camera_5s', about: 'One camera picture a second, from the last 5 seconds', input: 'image' },
];
/** The media names in `text` a model with these `inputs` can't take. */
export const flowMediaOff = (text: string, inputs: Set<string> | null) => FLOW_MEDIA.filter((m) => inputs && !inputs.has(m.input) && new RegExp(`@${m.name}(?![A-Za-z0-9_])`).test(text || ''));

export const FLOW_TYPES: Record<string, { label: string; color: string }> = {
  string: { label: 'Text', color: '#2563eb' },
  number: { label: 'Number', color: '#d97706' },
  label: { label: 'One of', color: '#0d9488' },
  list: { label: 'List', color: '#9333ea' },
  map: { label: 'Map', color: '#65a30d' },
  custom: { label: 'Custom', color: '#db2777' },
};

export const FLOW_ENDS = ['on_failure', 'on_success'];
/** Zoomed out further than this, names would run into each other: they show on hover only. */
export const FLOW_FAR = 0.42;
/** A node's box: width, the disc's centre, its radius, and where links leave it. */
export const FLOW = { w: 190, cx: 95, cy: 62, r: 56, reach: 86 };
export const FLOW_JOB_GAP = 200;
export const FLOW_FORK_GAP = 680;

export const flowBlankVar = (): FlowVar => ({ name: '', kind: 'string', description: '', labels: [], required: false, item: 'string', key: 'string', value: 'string', schema: '', nullable: true });
export const flowBlank = {
  node: (name: string, more: object = {}) => ({ name, instruction: '', say: '', turn_budget: 0, collects: [], until: '', until_reads: [], confirm: false, confirm_say: '', uninterruptible: false, next: '', ...more }),
  branch: (name: string, more: object = {}) => ({ name, type: 'concrete', paths: [], else: '', reads: [], ...more }),
  job: (kind: 'ai' | 'calc' | 'tool' = 'ai') => ({ kind, writes: '', tool: '', args: '', prompt: '', calc: '', engine: '', state: '', questions: [] as any[], structured: false, schema: '', on_fail: '', off_topic: '', ignore_off_topic: false }),
  fork: (name: string, more: object = {}) => ({ name, say: '', work: [flowBlank.job()], gather: '', ...more }),
  gather: (name: string, more: object = {}) => ({ name, template: '', calc: '', writes: '', timeout_ms: 0, next: '', ...more }),
  ai: (name: string, more: object = {}) => ({ name, engine: '', prompt: '', state: '', questions: [] as any[], tool: '', writes: '', timeout_ms: 0, next: '', on_error: '', ...more }),
  func: (name: string, more: object = {}) => ({ name, mode: 'text', tool: '', args: '', arguments: [] as any[], template: '', calc: '', writes: '', timeout_ms: 0, next: '', ...more }),
  /** A System 1 question of this kind (two blank options, none for find in picture). */
  question: (kind = 'choice') => ({ kind, question: '', options: kind === 'box' ? [] : [{ name: '', means: '' }, { name: '', means: '' }], writes: '' }),
};

/** A new flow: the four required steps, the greeting leading to the goal. */
export const flowSeed = (): FlowDef => ({
  call_turn_budget: 0,
  variables: [],
  branches: [],
  forks: [],
  gathers: [],
  ais: [],
  funcs: [],
  schemas: [],
  nodes: [
    flowBlank.node('acknowledge', { instruction: 'Greet the caller warmly and find out what they need.', until: 'The caller has what they came for', next: 'on_success' }),
    flowBlank.node('off_topic', { instruction: 'Answer briefly and kindly, then steer back to what the caller came for.' }),
    flowBlank.node('on_failure', { say: "I'm sorry, I can't help with that right now. Goodbye." }),
    flowBlank.node('on_success', { say: 'Thanks for calling. Goodbye!' }),
  ],
});

export const clone = <T>(o: T): T => JSON.parse(JSON.stringify(o));

/** Fill in lists an older or hand-written flow may lack. */
export function flowNormal(def: FlowDef): FlowDef {
  for (const k of ['nodes', 'branches', 'forks', 'gathers', 'ais', 'funcs', 'variables', 'schemas']) if (!Array.isArray(def[k])) def[k] = [];
  if (typeof def.call_turn_budget !== 'number') def.call_turn_budget = 0;
  return def;
}

export const flowKind = (s: FlowElement): Kind => ('mode' in s ? 'func' : 'paths' in s ? 'branch' : 'work' in s ? 'fork' : 'calc' in s ? 'gather' : 'on_error' in s ? 'ai' : 'node');
export const flowAll = (def: FlowDef): FlowElement[] => [...(def.nodes || []), ...(def.branches || []), ...(def.forks || []), ...(def.gathers || []), ...(def.ais || []), ...(def.funcs || [])];
export const flowState = (name: string, def: FlowDef): FlowElement | undefined => flowAll(def).find((s) => s.name === name);
export const flowOutside = (name: string) => name === 'off_topic' || FLOW_ENDS.includes(name);
export const flowTitle = (name: string) => FLOW_REQUIRED[name]?.title || name.replace(/_/g, ' ').replace(/^./, (c) => c.toUpperCase()) || 'Untitled';
export const flowColor = (s: FlowElement) => FLOW_REQUIRED[s.name]?.color || FLOW_KINDS[flowKind(s)].color;
export const flowGlyph = (s: FlowElement) => FLOW_REQUIRED[s.name]?.icon || FLOW_KINDS[flowKind(s)].icon;
export const flowUniqueName = (base: string, def: FlowDef) => {
  let n = base;
  let i = 2;
  while (flowState(n, def)) n = `${base}_${i++}`;
  return n;
};
/** The variables a text names (not `@turns_left`, `@current_state` or the call's media). */
export const flowMentions = (text: string | undefined) =>
  [...(text || '').matchAll(/@([A-Za-z0-9_]+)/g)].map((m) => m[1]).filter((n) => n !== 'turns_left' && n !== 'current_state' && !FLOW_MEDIA.some((m) => m.name === n));

export interface Out {
  key: string;
  to: string;
  when: string;
}

/** Where an element can go: each way out, and what shows on it. */
export function flowOuts(s: FlowElement): Out[] {
  const kind = flowKind(s);
  if (kind === 'node') {
    if (!s.next) return [];
    const known = s.collects.length ? `${s.collects.join(', ')} ${s.collects.length === 1 ? 'is' : 'are'} known` : '';
    const until = (s.until || '').trim();
    return [{ key: 'next', to: s.next, when: until || known ? `Followed once ${[known, until].filter(Boolean).join(' and ')}` : 'Followed once its reply has been heard in full' }];
  }
  if (kind === 'branch') {
    const ways = s.paths
      .map((p: any, i: number) => {
        const order = s.type === 'concrete' && s.paths.length > 1 ? ['1st', '2nd', '3rd'][i] || `${i + 1}th` : null;
        const cond = (p.if || '').trim();
        return { key: `path${i}`, to: p.to, when: cond ? `Followed when ${cond}${order ? ` (checked ${order})` : ''}` : 'Say when this path is followed' };
      })
      .filter((o: Out) => o.to);
    return s.else ? [...ways, { key: 'else', to: s.else, when: 'Followed when no other path fits' }] : ways;
  }
  if (kind === 'fork') return s.gather ? [{ key: 'gather', to: s.gather, when: 'Add a job first' }] : [];
  if (kind === 'gather') return s.next ? [{ key: 'next', to: s.next, when: 'Followed straight away, once it has combined' }] : [];
  return s.next ? [{ key: 'next', to: s.next, when: kind === 'func' ? 'Followed once the function is done' : 'Followed when the AI model has answered' }] : [];
}

// ── Jobs: drawn between parallel work and its Combine, one node each ──

/** Rows a fork's jobs need above and below it. */
export const flowJobReach = (s: FlowElement | undefined) => (s?.work ? Math.ceil(((s.work.length - 1) * FLOW_JOB_GAP) / 2 / 240) : 0);
export const flowJobId = (fork: string, i: number) => `${fork}::${i}`;
export interface Picked {
  node: string;
  job?: number;
}
export const flowPicked = (id: string): Picked => {
  const [node, job] = id.split('::');
  return job == null ? { node } : { node, job: +job };
};
export const flowPickedId = (sel: Picked | null) => (sel ? (sel.job == null ? sel.node : flowJobId(sel.node, sel.job)) : null);
export const flowJobTitle = (w: any, i: number) => (w.writes ? flowTitle(w.writes) : w.questions?.[0]?.writes ? flowTitle(w.questions[0].writes) : `${flowJobLook(w).add} ${i + 1}`);
export const flowLinkColor = (id: string, def: FlowDef) => {
  const s = flowState(id, def);
  if (s) return flowColor(s);
  const { node, job } = flowPicked(id);
  const w = flowState(node, def)?.work?.[job ?? -1];
  return w ? flowJobLook(w).color : FLOW_JOB.color;
};
/** A link's colours, end to end: a failure line is red all the way, an off-topic one orange. */
export const flowLinkEnds = (l: { key: string; from: string; to: string }, def: FlowDef) =>
  l.key === 'error' || l.key === 'fail' ? { from: '#e11d48', to: '#e11d48' } : l.key === 'offtopic' ? { from: '#e07b0a', to: '#e07b0a' } : { from: flowLinkColor(l.from, def), to: flowLinkColor(l.to, def) };
export interface XY {
  x: number;
  y: number;
}
export const flowJobAt = (a: XY, b: XY | undefined | null, i: number, n: number): XY => ({ x: b ? (a.x + b.x) / 2 : a.x + FLOW_FORK_GAP / 2, y: (b ? (a.y + b.y) / 2 : a.y) + (i - (n - 1) / 2) * FLOW_JOB_GAP });

/** Every job as a node: `where` gives an element's position, `more` adds to a job's data. */
export function flowJobNodes(def: FlowDef, where: (s: FlowElement) => XY, more: (f: FlowElement, w: any, i: number) => object) {
  return (def.forks || []).flatMap((f: FlowElement) => {
    const g = flowState(f.gather, def);
    return f.work.map((w: any, i: number) => ({
      id: flowJobId(f.name, i),
      type: 'job',
      position: w.position ? { x: w.position[0], y: w.position[1] } : flowJobAt(where(f), g && where(g), i, f.work.length),
      data: { work: w, index: i, count: f.work.length, fork: f.name, gather: f.gather, ...more(f, w, i) },
    }));
  });
}

/** Flows laid out before jobs had nodes: parallel work gets the room for them. */
export function flowRoom(def: FlowDef): FlowDef {
  (def.forks || []).forEach((f: FlowElement) => {
    const g = flowState(f.gather, def);
    const short = f.position && g?.position ? FLOW_FORK_GAP - (g.position[0] - f.position[0]) : 0;
    if (short > 0)
      [...flowAll(def), ...def.forks.flatMap((x: FlowElement) => x.work)].forEach((s: any) => {
        if (s.position && s.position[0] > f.position[0]) s.position[0] += short;
      });
  });
  return def;
}

export const flowWays = (name: string, def: FlowDef) => flowAll(def).flatMap(flowOuts).filter((o) => o.to === name).length;
/** Only a Combine takes several ways in. */
export const flowHasRoom = (t: FlowElement, def: FlowDef) => flowKind(t) === 'gather' || !flowWays(t.name, def);
export const flowLinked = (from: string, to: string, def: FlowDef) => {
  const s = flowState(from, def);
  return !!s && flowOuts(s).some((o) => o.to === to);
};

/** Has a + to add what comes next (or drag a link from). */
export const flowEar = (s: FlowElement) => {
  const k = flowKind(s);
  return k === 'node' ? !flowOutside(s.name) : k === 'branch' || k === 'fork' || !s.next;
};
/** Still has a way out to fill in. */
export const flowOpenEnd = (s: FlowElement) => {
  const k = flowKind(s);
  return k === 'node' ? !s.next : k === 'branch' ? !s.paths.length || !s.else : k === 'fork' ? !s.gather : !s.next;
};
/** Can be led to. */
export const flowTakes = (s: FlowElement) => s.name !== 'acknowledge' && s.name !== 'off_topic';
export const flowCanLink = (s: FlowElement, t: FlowElement, def: FlowDef) =>
  s.name !== t.name && flowEar(s) && !flowLinked(s.name, t.name, def) && flowTakes(t) && (flowKind(s) === 'fork' ? flowKind(t) === 'gather' && !s.gather : flowHasRoom(t, def));

/** A way out from `s` to `target`: most have one; a branch takes a path, then its otherwise, then more paths. */
export function flowJoin(s: FlowElement, target: string) {
  const kind = flowKind(s);
  if (kind === 'fork') s.gather = target;
  else if (kind !== 'branch') s.next = target;
  else {
    if (s.paths.length && !s.else) s.else = target;
    else s.paths.push({ if: '', to: target });
  }
}

/** A flow element's name, changed everywhere it is linked from. */
export function flowRename(d: FlowDef, was: string, to: string) {
  flowState(was, d).name = to;
  d.nodes.forEach((n: any) => {
    if (n.next === was) n.next = to;
  });
  d.branches.forEach((b: any) => {
    b.paths.forEach((p: any) => {
      if (p.to === was) p.to = to;
    });
    if (b.else === was) b.else = to;
  });
  d.forks.forEach((f: any) => {
    if (f.gather === was) f.gather = to;
  });
  d.gathers.forEach((g: any) => {
    if (g.next === was) g.next = to;
  });
  for (const x of flowAll(d)) for (const k of ['next', 'on_error', 'on_fail', 'off_topic_to']) if (x[k] === was) x[k] = to;
}

/** Remove elements and every way into them. */
export function flowRemove(d: FlowDef, gone: Set<string>) {
  for (const k of Object.values(FLOW_KINDS)) d[k.list] = (d[k.list] || []).filter((x: any) => !gone.has(x.name));
  d.nodes.forEach((n: any) => {
    if (gone.has(n.next)) n.next = '';
  });
  d.branches.forEach((b: any) => {
    b.paths = b.paths.filter((p: any) => !gone.has(p.to));
    if (gone.has(b.else)) b.else = '';
  });
  d.forks.forEach((f: any) => {
    if (gone.has(f.gather)) f.gather = '';
  });
  d.gathers.forEach((g: any) => {
    if (gone.has(g.next)) g.next = '';
  });
  for (const x of flowAll(d)) for (const k of ['next', 'on_error', 'on_fail', 'off_topic_to']) if (gone.has(x[k])) x[k] = '';
}

/** A variable renamed everywhere it is read or written. */
export function flowRenameVar(d: FlowDef, was: string, to: string) {
  if (!was) return;
  const swap = (list: string[]) => list.map((x) => (x === was ? to : x));
  const text = (t: string) => (t || '').replace(new RegExp(`@${was}(?![A-Za-z0-9_])`, 'g'), `@${to}`);
  d.nodes.forEach((n: any) => {
    n.collects = swap(n.collects);
    n.until_reads = swap(n.until_reads);
    n.instruction = text(n.instruction);
    n.say = text(n.say);
    n.confirm_say = text(n.confirm_say);
  });
  d.branches.forEach((b: any) => {
    b.reads = swap(b.reads);
    if (b.type === 'concrete')
      b.paths.forEach((p: any) => {
        p.if = text(p.if);
      });
  });
  // Work of every kind: what it writes, and every text it fills in.
  const work = (w: any) => {
    if (w.writes === was) w.writes = to;
    for (const k of ['args', 'prompt', 'state', 'template', 'calc', 'off_topic']) if (typeof w[k] === 'string') w[k] = text(w[k]);
    (w.arguments || []).forEach((a: any) => {
      a.expr = text(a.expr);
    });
    (w.questions || []).forEach((q: any) => {
      for (const k of ['writes', 'sure_writes', 'any_writes']) if (q[k] === was) q[k] = to;
      q.question = text(q.question);
      (q.options || []).forEach((o: any) => {
        for (const k of ['each', 'means', 'not', 'examples']) if (typeof o[k] === 'string') o[k] = text(o[k]);
      });
    });
  };
  d.forks.forEach((f: any) => {
    f.say = text(f.say);
    f.work.forEach(work);
  });
  d.gathers.forEach(work);
  d.ais.forEach(work);
  (d.funcs || []).forEach(work);
  d.nodes.forEach((n: any) => {
    if (n.off_topic) n.off_topic = text(n.off_topic);
  });
}

/** Every variable a piece of work writes (an AI call's questions each write their own). */
export const flowWrites = (w: any): string[] => [w.writes, ...(w.questions || []).flatMap((q: any) => [q.writes, q.sure_writes, q.any_writes])].filter(Boolean);

/** Variables written by work (parallel jobs, a Combine, an AI call), not asked of the caller. */
export const flowComputed = (def: FlowDef, name: string) =>
  [...def.forks.flatMap((f: any) => f.work), ...def.gathers, ...def.ais, ...(def.funcs || [])].some((w: any) => flowWrites(w).includes(name));

export interface Link extends Out {
  from: string;
  bend: number;
}

/** Every link: a pair linked both ways, or twice, bows apart. */
export function flowLinks(def: FlowDef): Link[] {
  const all = flowAll(def).flatMap((s) => {
    const out = flowOuts(s)
      .filter((o) => flowState(o.to, def))
      .map((o) => ({ ...o, from: s.name }));
    if (flowKind(s) !== 'fork' || !s.work.length) return out;
    return s.work.flatMap((_: unknown, i: number) => {
      const id = flowJobId(s.name, i);
      return [{ key: `job${i}`, from: s.name, to: id, when: 'Followed as soon as the parallel work starts, with the other jobs' }, ...out.map((o) => ({ ...o, from: id, when: 'Followed when this job finishes. The Combine waits for every job' }))];
    });
  });
  // A handler of its own (not a default) is wired: off topic to its Function step, failure to its step.
  for (const s of flowAll(def)) {
    const fail = flowFailField(s, def);
    const to = fail && s[fail];
    if (flowKind(s) === 'node' && s.off_topic_to && flowState(s.off_topic_to, def)) all.push({ key: 'offtopic', from: s.name, to: s.off_topic_to, when: 'Runs when the caller goes off topic, then comes back' });
    if (to && to !== 'on_failure' && flowState(to, def)) all.push({ key: 'fail', from: s.name, to, when: 'Followed if it fails' });
  }
  return all.map((l, i) => ({ ...l, bend: all.some((o) => o.from === l.to && o.to === l.from) ? 44 : all.slice(0, i).filter((o) => o.from === l.from && o.to === l.to).length * 44 }));
}

// ── Variables and the expression checker ──

export interface VarPath {
  name: string;
  about: string;
  v: FlowVar;
}

/** Every variable, and every field inside a custom one. */
export function flowPaths(def: FlowDef): VarPath[] {
  const out: VarPath[] = [];
  const walk = (v: FlowVar, path: string, about: string, depth: number) => {
    out.push({ name: path, about: about || FLOW_TYPES[v.kind]?.label || '', v });
    if (v.kind === 'custom' && depth < 6)
      (def.schemas || [])
        .find((s: any) => s.name === v.schema)
        ?.fields.filter((f: any) => f.name)
        .forEach((f: any) => walk(f, `${path}.${f.name}`, f.description, depth + 1));
  };
  (def.variables || []).filter((v: FlowVar) => v.name).forEach((v: FlowVar) => walk(v, v.name, v.description, 0));
  return out;
}

interface ExprType {
  k: 'number' | 'text' | 'list' | 'object';
  labels?: string[];
  inner?: ExprType;
  nullable?: boolean;
}
const flowPrimaryType = (v: FlowVar, k: string): ExprType => (k === 'number' ? { k: 'number' } : k === 'label' ? { k: 'text', labels: v.labels } : { k: 'text' });
export function flowExprType(v: FlowVar): ExprType {
  const one = (k: string) => flowPrimaryType(v, k);
  if (v.kind === 'custom' || v.kind === 'map') return { k: 'object' };
  return v.kind === 'list' ? { k: 'list', inner: one(v.item) } : one(v.kind);
}

type Token = { t: 'var'; name: string } | { t: 'num'; text: string } | { t: 'str'; value: string; text: string } | { t: 'null'; text: string } | { t: 'op'; op: string } | { t: '(' } | { t: ')' };

/**
 * What is wrong with a condition (`kind` 'cond') or a calculation ('calc'),
 * as the type checker of src/expr.rs sees it; null when nothing is. The
 * server has the last word.
 */
export function flowExprError(def: FlowDef, text: string, kind: 'cond' | 'calc'): string | null {
  const paths = flowPaths(def);
  const tokens: Token[] = [];
  const re = /\s*(?:(@[A-Za-z0-9_.]*)|(\d[\d.]*)|("[^"]*"|'[^']*')|(null\b)|(&&|\|\||==|!=|>=|<=|>|<|!|\+|-|\*|\/)|(\(|\)))/y;
  const end = text.trimEnd().length;
  const CMP = ['==', '!=', '>=', '<=', '>', '<'];
  const ARITH = ['+', '-', '*', '/'];
  let at = 0;
  const fail = (m: string): never => {
    throw new Error(m);
  };
  try {
    while (at < end) {
      re.lastIndex = at;
      const m = re.exec(text);
      if (!m) {
        const rest = text.slice(at).trim();
        if (rest[0] === '"' || rest[0] === "'") fail('This text has no closing quote');
        fail(`\`${rest.split(/\s/)[0]}\` isn't allowed: variables start with @, and text goes in quotes`);
      }
      const mm = m as RegExpExecArray;
      at = re.lastIndex;
      if (mm[1] != null) {
        const name = mm[1].slice(1).replace(/\.+$/, '');
        if (!name) fail('A variable needs a name after @');
        tokens.push({ t: 'var', name });
      } else if (mm[2] != null) {
        if (Number.isNaN(+mm[2])) fail(`${mm[2]} is not a number`);
        tokens.push({ t: 'num', text: mm[2] });
      } else if (mm[3] != null) tokens.push({ t: 'str', value: mm[3].slice(1, -1), text: mm[3] });
      else if (mm[4] != null) tokens.push({ t: 'null', text: 'null' });
      else if (mm[5] != null) tokens.push({ t: 'op', op: mm[5] });
      else tokens.push({ t: mm[6] as '(' | ')' });
    }
    let i = 0;
    const peek = (): Token | undefined => tokens[i];
    const eat = (ops: string[]) => {
      const p = peek();
      return p?.t === 'op' && ops.includes(p.op) ? (tokens[i++] as { op: string }).op : null;
    };
    const close = () => {
      if (peek()?.t !== ')') fail('A bracket is never closed');
      i++;
    };
    const noArith = 'No arithmetic in a condition: use a calculation for that';
    const noCmp = 'No comparing in a calculation: use a condition for that';
    const show = (a: Token) => (a.t === 'var' ? `@${a.name}` : 'text' in a ? a.text : '');
    const typeOf = (a: Token): ExprType | null => {
      if (a.t === 'num') return { k: 'number' };
      if (a.t === 'str') return { k: 'text' };
      if (a.t === 'null') return null;
      if (a.t !== 'var') return null;
      const inMap = paths.find((x) => x.v.kind === 'map' && a.name.startsWith(`${x.name}.`));
      if (inMap) return { ...flowPrimaryType(inMap.v, inMap.v.value), nullable: true };
      const p = paths.find((x) => x.name === a.name);
      if (!p) fail(`@${a.name} isn't a variable`);
      return { ...flowExprType(p!.v), nullable: p!.v.nullable };
    };
    const atom = (): Token => {
      const a = tokens[i++];
      if (!a) fail('It ends too early');
      if (a.t === 'op') fail(ARITH.includes(a.op) ? noArith : `\`${a.op}\` is missing what comes before it`);
      if (a.t === '(' || a.t === ')') fail('Expected a variable or a value here');
      return a;
    };
    // eslint-disable-next-line prefer-const
    let or: () => void;
    const compare = (): void => {
      if (eat(['!'])) return compare();
      if (peek()?.t === '(') {
        i++;
        or();
        close();
        return;
      }
      const a = atom();
      const op = eat(CMP);
      if (!op) {
        const p = peek();
        fail(p?.t === 'op' && ARITH.includes(p.op) ? noArith : `${show(a)} must be compared with something`);
      }
      const b = atom();
      const ta = typeOf(a);
      const tb = typeOf(b);
      const ordering = op !== '==' && op !== '!=';
      if (!ta && !tb) fail("null can't be compared with null");
      if (!ta || !tb) {
        if (ordering) fail(`${op} can't be used with null`);
        if (!(ta || tb)!.nullable) fail(`${show(ta ? a : b)} can't be null`);
        return;
      }
      if (ordering) {
        if (ta.k === 'number' && tb.k === 'number') return;
        fail(`${op} needs numbers, and ${show(ta.k === 'number' ? b : a)} isn't one`);
      }
      const fits = (x: ExprType, y: ExprType) => (x.k === 'number' && y.k === 'number') || (x.k === 'text' && y.k === 'text');
      if (!(ta.k === 'list' ? fits(ta.inner!, tb) : tb.k === 'list' ? fits(tb.inner!, ta) : fits(ta, tb))) fail(`${show(a)} and ${show(b)} are different types`);
      (
        [
          [ta, b],
          [tb, a],
        ] as [ExprType, Token][]
      ).forEach(([ty, other]) => {
        const labels = ty.labels || ty.inner?.labels;
        if (labels && other.t === 'str' && !labels.includes(other.value)) fail(`"${other.value}" isn't one of its choices: ${labels.join(', ')}`);
      });
    };
    const and = () => {
      compare();
      while (eat(['&&'])) compare();
    };
    or = () => {
      and();
      while (eat(['||'])) and();
    };
    // eslint-disable-next-line prefer-const
    let add: () => void;
    const unary = (): void => {
      if (eat(['-'])) return unary();
      const a = tokens[i++];
      if (!a) fail('It ends too early');
      if (a.t === '(') {
        add();
        close();
        return;
      }
      if (a.t === 'op') fail(noCmp);
      if (a.t === 'str' || a.t === 'null') fail('A calculation takes only numbers');
      if (a.t === 'var') {
        const ty = typeOf(a);
        if (ty?.k !== 'number') fail(`@${a.name} isn't a number`);
        return;
      }
      if (a.t !== 'num') fail('Expected a variable or a number here');
    };
    const mul = () => {
      unary();
      while (eat(['*', '/'])) unary();
    };
    add = () => {
      mul();
      while (eat(['+', '-'])) mul();
    };
    if (kind === 'cond') or();
    else add();
    const left = peek();
    if (left) fail(left.t === ')' ? 'A closing bracket has no opening one' : left.t === 'op' ? (ARITH.includes(left.op) ? noArith : noCmp) : 'An operator is missing between two values');
    return null;
  } catch (e) {
    return (e as Error).message;
  }
}

/** Does a value fit a variable? As the server's coerce does. */
export function flowValueError(def: FlowDef, v: FlowVar, value: unknown, depth = 0): string | null {
  const name = v.name || 'It';
  const one = (k: string, x: unknown) =>
    k === 'number'
      ? typeof x === 'number' || (typeof x === 'string' && x.trim() && !Number.isNaN(+x))
        ? null
        : `${name} must be a number`
      : k === 'label'
        ? (v.labels || []).includes(x)
          ? null
          : `${name} must be one of: ${(v.labels || []).join(', ')}`
        : typeof x === 'string' && x.trim()
          ? null
          : `${name} must be non-empty text`;
  if (v.kind === 'list') {
    if (!Array.isArray(value)) return `${name} must be a list`;
    for (const x of value) {
      const e = one(v.item, x);
      if (e) return e;
    }
    return null;
  }
  if (v.kind === 'map') {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return `${name} must be a map of keys to values`;
    for (const [k, x] of Object.entries(value)) {
      if (!k.trim() || (v.key === 'number' && Number.isNaN(+k))) return `"${k}" can't be a key of ${name}`;
      const e = one(v.value, x);
      if (e) return e;
    }
    return null;
  }
  if (v.kind !== 'custom') return one(v.kind, value);
  const s = (def.schemas || []).find((x: any) => x.name === v.schema);
  if (!s) return `No schema named ${v.schema || '(none)'}`;
  if (!value || typeof value !== 'object' || Array.isArray(value)) return `${name} must have the fields of ${s.name}`;
  const extra = Object.keys(value).find((k) => !s.fields.some((f: any) => f.name === k));
  if (extra) return `${name} has no field ${extra}`;
  if (depth > 6) return null;
  for (const f of s.fields) {
    const x = (value as any)[f.name] ?? f.default;
    if (x != null) {
      const e = flowValueError(def, f, x, depth + 1);
      if (e) return e;
    } else if (f.required) return `${name} needs its ${f.name}`;
  }
  return null;
}

/** What is wrong with a variable's or a field's type. */
export function flowTypeProblem(def: FlowDef, v: FlowVar): string | null {
  const primary = v.kind === 'list' ? v.item : v.kind === 'map' ? v.value : v.kind;
  if (primary === 'label' && !(v.labels || []).length) return 'add choices';
  if (v.kind === 'custom' && !(def.schemas || []).some((s: any) => s.name === v.schema)) return 'pick a schema';
  if (v.default == null) return v.nullable !== false ? null : "it can't be null, so it needs a default";
  const e = flowValueError(def, v, v.default);
  return e ? `its default doesn't fit: ${e}` : null;
}

export interface Problem {
  text: string;
  node?: string;
  job?: number;
  variables?: boolean;
  schemas?: boolean;
}

/** The HTTP tools a flow may use (only enabled ones count); `parameters` is the tool's JSON Schema. */
export interface ToolLike {
  name: string;
  enabled: boolean;
  description?: string;
  parameters?: string;
}

// ── Handlers: off topic and failure ──

/** How a step handles off topic: the flow's default, its own instruction, or a Function step (`fn:<name>`). */
export const flowOffTopic = (x: FlowElement) => (x.off_topic_to ? `fn:${x.off_topic_to}` : (x.off_topic || '').trim() ? 'own' : 'default');
/** Set how a step handles off topic (see `flowOffTopic`). */
export function flowSetOffTopic(x: FlowElement, v: string) {
  x.ignore_off_topic = false;
  x.off_topic_to = v.startsWith('fn:') ? v.slice(3) : '';
  if (v !== 'own') x.off_topic = '';
  else if (!(x.off_topic || '').trim()) x.off_topic = 'Answer in a few words, then come back to this step.';
}
/** Where an element keeps its fail handler, if it can fail. A Combine can, once work leads to it. */
export const flowFailField = (s: FlowElement, def: FlowDef): string | null => {
  const k = flowKind(s);
  return k === 'ai' ? 'on_error' : k === 'node' && !flowOutside(s.name) ? 'on_fail' : k === 'gather' && (def.forks || []).some((f: any) => f.gather === s.name) ? 'on_fail' : null;
};

// ── Tool arguments ──

/** How each kind of argument is given. */
export const FLOW_ARG_KINDS: Record<string, { label: string; color: string; help: string }> = {
  string: { label: 'Text', color: '#2563eb', help: 'Text, with @variables.' },
  number: { label: 'Number', color: '#d97706', help: 'A calculation: number variables, numbers, + - * / and brackets.' },
  integer: { label: 'Whole number', color: '#d97706', help: 'A calculation that comes out whole.' },
  boolean: { label: 'Yes or no', color: '#0d9488', help: 'A condition: && || ! == != > >= < <=.' },
  choice: { label: 'One of', color: '#0d9488', help: 'One of its values, or a choice variable that only takes them.' },
  json: { label: 'JSON', color: '#db2777', help: 'JSON, with @variables.' },
};
export interface ToolArg {
  name: string;
  kind: string;
  expr: string;
  choices: string[];
  required: boolean;
  about: string;
}
/** A tool's arguments as the flow stores them: from its schema, with the values already given. */
export function flowToolArgs(tools: ToolLike[], toolName: string, given: any[] = []): ToolArg[] {
  const tool = tools.find((t) => t.name === toolName);
  let schema: any = {};
  try {
    schema = JSON.parse(tool?.parameters || '{}') || {};
  } catch {
    /* not JSON: no arguments */
  }
  const required: string[] = schema.required || [];
  return Object.entries<any>(schema.properties || {}).map(([name, p]) => {
    const kind = p?.enum ? 'choice' : ['string', 'number', 'integer', 'boolean'].includes(p?.type) ? p.type : 'json';
    const was = given.find((a) => a.name === name && a.kind === kind);
    return { name, kind, expr: was?.expr || '', choices: p?.enum ? p.enum.map(String) : [], required: required.includes(name), about: p?.description || '' };
  });
}
/** The stored form of `flowToolArgs` (no `about`). */
export const flowArgsStored = (args: ToolArg[]) => args.map(({ about: _about, ...a }) => a);
/** The tool's arguments changed since they were filled in. */
export const flowArgsStale = (tools: ToolLike[], x: FlowElement) => {
  const fresh = flowToolArgs(tools, x.tool, x.arguments || []);
  const had = x.arguments || [];
  return fresh.length !== had.length || fresh.some((a, i) => a.kind !== had[i]?.kind || a.name !== had[i]?.name);
};

/** What a Function step does. */
export const FLOW_FUNC_MODES: Record<string, { label: string; about: string }> = {
  tool: { label: 'Call a tool', about: 'Runs one of your tools with the arguments you give' },
  text: { label: 'Fill in text', about: 'Text with @variables filled in, no AI' },
  calc: { label: 'Calculate', about: 'A number from number variables: + - * / and brackets' },
};

// ── System 1 questions ──

/** The kinds of question System 1 answers (OpenRouter's Decisions types), and where each answer goes. */
export const FLOW_ASKS: Record<string, { label: string; about: string; saves: string; kinds: string[]; make: (q: any) => object; sure?: string }> = {
  yes_no: { label: 'Yes or no', about: 'Does something hold? It gives the probability of yes.', saves: 'yes or no', kinds: ['label', 'string'], make: () => ({ kind: 'label', labels: ['yes', 'no'] }), sure: 'Also save the probability of yes' },
  choice: { label: 'Choice', about: 'Which one of your options? It gives a probability for each.', saves: 'the chosen option’s name', kinds: ['label', 'string'], make: (q) => ({ kind: 'label', labels: q.options.map((o: any) => o.name).filter(Boolean) }), sure: 'Also save its confidence' },
  many: { label: 'Several can be true', about: 'Which of your options hold? Each is its own yes or no, so several (or none) may.', saves: 'the list of options that hold', kinds: ['list'], make: () => ({ kind: 'list', item: 'string' }) },
  score: { label: 'Score', about: 'Where on your ordered scale? Up to 10 levels.', saves: 'the level’s number, from 1', kinds: ['number'], make: () => ({ kind: 'number' }), sure: 'Also save its confidence' },
  box: { label: 'Find in picture', about: 'Where is a thing in a picture? It gives the box around it.', saves: 'where it is: top, bottom, left and right, from 0 to 1', kinds: ['string', 'custom', 'map'], make: () => ({ kind: 'string' }), sure: 'Also save its confidence' },
};
const flowUses = (t: string | undefined) => new Set((t || '').match(/@(item|index)(?![A-Za-z0-9_])/g)?.map((m) => m.slice(1)) || []);
/**
 * Options made from a list during the call, one per item: what is wrong with
 * them, or null. The name and meaning use @item and @index (each one, and
 * both between them), as System 1 is best told what each candidate is.
 */
export function flowEachProblem(o: any): string | null {
  const n = flowUses(o.name);
  const m = flowUses(o.means);
  return !o.each || o.each === '@' ? 'Choose a list' : !n.size ? 'The name must use @item or @index' : !m.size ? 'The meaning must use @item or @index' : new Set([...n, ...m]).size < 2 ? 'Use both @item and @index at least once, between the name and the meaning' : null;
}
/** A list option's text for one item (`@item`, `@item.field`, `@index`), as a preview. */
export function flowEachName(t: string, item: unknown, index: number): string {
  const pick = (path: string) => path.split('.').slice(1).reduce<any>((v, k) => (v && typeof v === 'object' ? v[k] : undefined), item);
  return (t || '@index')
    .replace(/@item((?:\.[A-Za-z_]\w*)*)/g, (_m, path: string) => {
      const v = path ? pick(`x${path}`) : item;
      return typeof v === 'object' && v !== null ? JSON.stringify(v) : String(v ?? '');
    })
    .replace(/@index(?![A-Za-z0-9_])/g, String(index));
}

/** What keeps the flow from running: the server's own checks, shown where they can be fixed. */
export function flowProblems(def: FlowDef, tools: ToolLike[] = []): Problem[] {
  def = flowNormal(def);
  const out: Problem[] = [];
  const vars = new Set(def.variables.map((v: FlowVar) => v.name));
  const all = flowAll(def);
  const names = new Set(all.map((s) => s.name));
  const written = new Set<string>();
  const title = flowTitle;
  const known = (name: string, s: { name: string }, what: string) => {
    if (!vars.has(name)) out.push({ text: `${title(s.name)} ${what} the unknown variable ${name || '(none)'}`, node: s.name });
  };
  const enabled = (name: string) => tools.some((t) => t.enabled && t.name === name);
  const write = (v: string, node: string) => {
    known(v, { name: node }, 'writes');
    if (written.has(v)) out.push({ text: `Two jobs write ${v}`, node });
    written.add(v);
  };
  for (const req of Object.keys(FLOW_REQUIRED)) if (!def.nodes.some((n: any) => n.name === req)) out.push({ text: `The ${FLOW_REQUIRED[req].title} step is missing` });
  def.variables.forEach((v: FlowVar, i: number) => {
    if (!/^[A-Za-z0-9_]{1,50}$/.test(v.name)) out.push({ text: `Variable ${i + 1} needs a name`, variables: true });
    else if (def.variables.findIndex((o: FlowVar) => o.name === v.name) !== i) out.push({ text: `Two variables are named ${v.name}`, variables: true });
    if (!(v.description || '').trim()) out.push({ text: `Say what ${v.name || `variable ${i + 1}`} means`, variables: true });
    const wrong = flowTypeProblem(def, v);
    if (wrong) out.push({ text: `${v.name || `Variable ${i + 1}`}: ${wrong}`, variables: true });
  });
  (def.schemas || []).forEach((s: any, i: number) => {
    const called = s.name || `Schema ${i + 1}`;
    if (!/^[A-Za-z0-9_]{1,50}$/.test(s.name)) out.push({ text: `Schema ${i + 1} needs a name`, schemas: true });
    else if (def.schemas.findIndex((o: any) => o.name === s.name) !== i) out.push({ text: `Two schemas are named ${s.name}`, schemas: true });
    if (!s.fields.length) out.push({ text: `${called} has no fields`, schemas: true });
    s.fields.forEach((f: any, j: number) => {
      if (!/^[A-Za-z0-9_]{1,50}$/.test(f.name) || s.fields.findIndex((o: any) => o.name === f.name) !== j) out.push({ text: `${called}: field ${j + 1} needs its own name`, schemas: true });
      const wrong = flowTypeProblem(def, f);
      if (wrong) out.push({ text: `${called}.${f.name || j + 1}: ${wrong}`, schemas: true });
    });
    const todo = [s.name];
    const been = new Set<string>();
    while (todo.length)
      for (const f of def.schemas.find((o: any) => o.name === todo.pop())?.fields || []) {
        if (f.kind !== 'custom') continue;
        if (f.schema === s.name) {
          out.push({ text: `${called} holds itself`, schemas: true });
          todo.length = 0;
          break;
        }
        if (!been.has(f.schema)) {
          been.add(f.schema);
          todo.push(f.schema);
        }
      }
  });
  if (names.size !== all.length) out.push({ text: 'Two elements have the same name' });
  const goes = (s: FlowElement, to: string, what: string) => {
    if (!to) out.push({ text: `${title(s.name)}: ${what}`, node: s.name });
    else if (!names.has(to)) out.push({ text: `${title(s.name)} leads to a step that's gone`, node: s.name });
  };

  // A tool's arguments: required ones filled, each a value of its type, and up to date with the tool.
  const argProblems = (x: any, who: string, node: string) => {
    const at = { name: node };
    if (!(x.arguments || []).length && (x.args || '').trim()) return flowMentions(x.args).forEach((n) => known(n, at, 'reads'));
    if (flowArgsStale(tools, x)) out.push({ text: `${who}: ${x.tool}'s arguments changed. Open it to fill them in again`, node });
    for (const a of x.arguments || []) {
      const which = `${who}, argument ${a.name}`;
      if (!(a.expr || '').trim()) {
        if (a.required) out.push({ text: `${which} is required`, node });
        continue;
      }
      if (a.kind === 'number' || a.kind === 'integer' || a.kind === 'boolean') {
        const e = flowExprError(def, a.expr, a.kind === 'boolean' ? 'cond' : 'calc');
        if (e) out.push({ text: `${which}: ${e}`, node });
      } else if (a.kind === 'choice') {
        const v = a.expr.startsWith('@') && def.variables.find((y: FlowVar) => y.name === a.expr.slice(1));
        const fits = a.expr.startsWith('@') ? !!v && v.kind === 'label' && v.labels.every((l: string) => a.choices.includes(l)) : a.choices.includes(a.expr);
        if (!fits) out.push({ text: `${which} must be one of ${a.choices.join(', ')}`, node });
      } else flowMentions(a.expr).forEach((n) => known(n, at, 'reads'));
    }
  };
  const toolProblems = (x: any, who: string, node: string) => {
    if (!x.tool) out.push({ text: `${who} needs a tool`, node });
    else if (!enabled(x.tool)) out.push({ text: `${who} uses ${x.tool}, which isn't an enabled tool`, node });
    if (x.tool) argProblems(x, who, node);
  };
  const calcProblems = (x: any, who: string, node: string) => {
    if (!(x.calc || '').trim()) out.push({ text: `${who} needs a calculation`, node });
    else {
      const e = flowExprError(def, x.calc, 'calc');
      if (e) out.push({ text: `${who}: ${e}`, node });
    }
    if (x.writes && def.variables.find((v: FlowVar) => v.name === x.writes)?.kind !== 'number') out.push({ text: `${who}: a calculation saves in a number variable`, node });
    flowMentions(x.calc).forEach((n) => known(n, { name: node }, 'reads'));
  };
  // What an AI call needs, whether a step or a job: `who` names it, `node` is where it is fixed.
  const aiProblems = (a: any, who: string, node: string, writes: (v: string) => void) => {
    const at = { name: node };
    if (a.engine === 'system1') {
      if (!(a.state || '').trim()) out.push({ text: `${who}: say what System 1 looks at`, node });
      if (!(a.questions || []).length) out.push({ text: `${who} needs a question`, node });
      (a.questions || []).forEach((q: any, i: number) => {
        const which = `${who}, question ${i + 1}`;
        const opts: any[] = q.options || [];
        const described = opts.filter((o) => (o.means || '').trim()).length;
        if (!(q.question || '').trim()) out.push({ text: `${which} is empty`, node });
        const listed = opts.filter((o) => o.each !== undefined);
        const manual = opts.filter((o) => o.each === undefined);
        const bad = listed.map(flowEachProblem).find(Boolean);
        const choice = q.kind === 'choice' || q.kind === 'many';
        if (bad) out.push({ text: `${which}: ${bad}`, node });
        else if (choice && ((manual.length < 2 && !listed.length) || manual.some((o) => !/^[A-Za-z0-9_]{1,50}$/.test(o.name) || !(o.means || '').trim()))) out.push({ text: `${which}: each option needs a name (letters, digits, _) and what it means`, node });
        else if (choice && new Set(manual.map((o) => o.name)).size !== manual.length) out.push({ text: `${which}: two options have the same name`, node });
        if (q.kind === 'score' && (described < 2 || described !== opts.length)) out.push({ text: `${which}: describe two or more levels`, node });
        writes(q.writes);
        if (q.sure_writes) writes(q.sure_writes);
        if (q.any_writes) writes(q.any_writes);
        // A list's options read the list, and their own @item and @index.
        const reads = [...flowMentions(q.question), ...manual.flatMap((o) => flowMentions(o.means)), ...listed.flatMap((o) => [...flowMentions(o.each), ...flowMentions(`${o.name} ${o.means}`).filter((n) => n !== 'item' && n !== 'index')])];
        reads.forEach((n) => known(n, at, 'reads'));
      });
      flowMentions(a.state || '').forEach((n) => known(n, at, 'reads'));
      return;
    }
    if (!(a.prompt || '').trim()) out.push({ text: `${who} needs a prompt`, node });
    if (a.structured) {
      const sc = (def.schemas || []).find((x: any) => x.name === a.schema);
      const v = def.variables.find((x: FlowVar) => x.name === a.writes);
      if (!sc) out.push({ text: `${who}: pick the schema of its answer`, node });
      else if (a.writes && (v?.kind !== 'custom' || v.schema !== a.schema)) out.push({ text: `${who}: its answer goes in a variable of schema ${a.schema}`, node });
    }
    writes(a.writes);
    if (a.tool && !enabled(a.tool)) out.push({ text: `${who} uses ${a.tool}, which isn't an enabled tool`, node });
    if (a.tool && /@(mic|camera)_/.test(a.prompt)) out.push({ text: `${who}: a prompt with audio or pictures can't call a tool`, node });
    if (a.structured && a.tool) out.push({ text: `${who}: a structured answer can't call a tool`, node });
    flowMentions(a.prompt).forEach((n) => known(n, at, 'reads'));
  };

  def.forks.forEach((f: any) => {
    goes(f, f.gather, 'needs a Combine');
    if (!f.work.length) out.push({ text: `${title(f.name)} has no work`, node: f.name });
    f.work.forEach((w: any, i: number) => {
      const before = out.length;
      const kind = flowJobKind(w);
      const who = `${title(f.name)}, job ${i + 1}`;
      const writes = (v: string) => (v ? write(v, f.name) : out.push({ text: `${who} needs a variable for its result`, node: f.name }));
      if (kind === 'ai') aiProblems(w, who, f.name, writes);
      else if (kind === 'calc') {
        writes(w.writes);
        calcProblems(w, who, f.name);
      } else {
        toolProblems(w, who, f.name);
        writes(w.writes);
      }
      out.slice(before).forEach((p) => {
        p.job = i;
      });
    });
  });
  def.gathers.forEach((g: any) => {
    goes(g, g.next, 'say where it goes next');
    if (g.on_fail && g.on_fail !== 'on_failure' && !names.has(g.on_fail)) out.push({ text: `${title(g.name)}: its fail node is gone`, node: g.name });
    const template = (g.template || '').trim();
    const calc = (g.calc || '').trim();
    if (template && calc) out.push({ text: `${title(g.name)}: a template or a calculation, not both`, node: g.name });
    if (template || calc) write(g.writes, g.name);
    [...flowMentions(g.template), ...flowMentions(g.calc)].forEach((n) => known(n, g, 'reads'));
    if (calc) {
      const e = flowExprError(def, g.calc, 'calc');
      if (e) out.push({ text: `${title(g.name)}: ${e}`, node: g.name });
      else if (g.writes && def.variables.find((v: FlowVar) => v.name === g.writes)?.kind !== 'number') out.push({ text: `${title(g.name)}: a calculation's result needs a number variable`, node: g.name });
    }
  });
  def.funcs.forEach((f: any) => {
    const who = title(f.name);
    if (!all.some((x) => x.off_topic_to === f.name) || flowWays(f.name, def)) goes(f, f.next, 'say where it goes next');
    if (f.mode === 'tool') {
      toolProblems(f, who, f.name);
      if (f.writes) write(f.writes, f.name);
    } else if (f.mode === 'calc') {
      write(f.writes, f.name);
      calcProblems(f, who, f.name);
    } else {
      if (!(f.template || '').trim()) out.push({ text: `${who} needs its text`, node: f.name });
      write(f.writes, f.name);
      flowMentions(f.template).forEach((n) => known(n, f, 'reads'));
    }
  });
  for (const x of all) if (x.off_topic_to && !def.funcs.some((f: any) => f.name === x.off_topic_to)) out.push({ text: `${title(x.name)}: its off-topic function is gone`, node: x.name });
  def.ais.forEach((a: any) => {
    goes(a, a.next, 'say where it goes next');
    if (a.on_error && !names.has(a.on_error)) out.push({ text: `${title(a.name)}: its fail node is gone`, node: a.name });
    aiProblems(a, title(a.name), a.name, (v) => write(v, a.name));
  });
  all
    .filter((s) => flowKind(s) !== 'gather')
    .forEach((s) => {
      const n = flowWays(s.name, def);
      if (n > 1) out.push({ text: `${title(s.name)} has ${n} ways in. Lead them through a Combine`, node: s.name });
    });
  def.nodes.forEach((s: any) => {
    if (!s.instruction.trim() && !s.say.trim()) out.push({ text: `${title(s.name)}: say what happens here`, node: s.name });
    if (s.instruction.trim() && s.say.trim()) out.push({ text: `${title(s.name)}: pick an instruction or a fixed line, not both`, node: s.name });
    if (!flowOutside(s.name)) goes(s, s.next, 'say where it goes next');
    if (s.on_fail && !names.has(s.on_fail)) out.push({ text: `${title(s.name)}: its fail node is gone`, node: s.name });
    s.collects.forEach((v: string) => {
      known(v, s, 'collects');
      if (written.has(v)) out.push({ text: `${title(s.name)} collects ${v}, which work writes`, node: s.name });
    });
    s.until_reads.forEach((v: string) => known(v, s, 'rests on'));
  });
  def.branches.forEach((b: any) => {
    if (!b.paths.length) out.push({ text: `${title(b.name)} needs a path`, node: b.name });
    goes(b, b.else, 'say where it goes otherwise');
    b.paths.forEach((p: any, i: number) => {
      goes(b, p.to, `path ${i + 1} goes nowhere`);
      if (!p.if.trim()) out.push({ text: `${title(b.name)}: path ${i + 1} needs a condition`, node: b.name });
      else if (b.type === 'concrete') {
        const e = flowExprError(def, p.if, 'cond');
        if (e) out.push({ text: `${title(b.name)}, path ${i + 1}: ${e}`, node: b.name });
      }
    });
    if (b.type === 'fuzzy') b.reads.forEach((v: string) => known(v, b, 'rests on'));
  });
  def.variables
    .filter((v: FlowVar) => v.required && !def.nodes.some((n: any) => n.collects.includes(v.name)))
    .forEach((v: FlowVar) => out.push({ text: `${v.name} is required, but no step collects it`, variables: true }));
  const onward = (name: string) => {
    const s = flowState(name, def);
    return s ? flowOuts(s).map((o) => o.to) : [];
  };
  all
    .filter((s) => flowKind(s) !== 'node')
    .forEach((s) => {
      const todo = onward(s.name);
      const been = new Set<string>();
      while (todo.length) {
        const at = todo.pop()!;
        if (at === s.name) {
          out.push({ text: `${title(s.name)} loops back without passing a step`, node: s.name });
          break;
        }
        const t = flowState(at, def);
        if (t && flowKind(t) !== 'node' && !been.has(at)) {
          been.add(at);
          todo.push(...onward(at));
        }
      }
    });
  const seen = new Set(['acknowledge', 'off_topic', 'on_failure']);
  const todo = [...seen];
  // Handlers reach their steps too: off topic, and failure.
  const reach = (name: string) => {
    const s = flowState(name, def);
    const f = s && flowFailField(s, def);
    return [...onward(name), ...(s ? [s.off_topic_to, f && s[f]] : [])].filter(Boolean) as string[];
  };
  while (todo.length)
    for (const to of reach(todo.pop()!))
      if (!seen.has(to)) {
        seen.add(to);
        todo.push(to);
      }
  all.filter((s) => !seen.has(s.name)).forEach((s) => out.push({ text: `Nothing leads to ${title(s.name)}`, node: s.name }));
  return out;
}

/**
 * Left to right by the longest way from the start, so everything points
 * forward. A branch's otherwise carries straight on and its paths fan out
 * above; the two side steps go underneath. Mutates and returns `def`.
 */
export function flowTidy(def: FlowDef): FlowDef {
  def = flowNormal(def);
  const col: Record<string, number> = {};
  const row: Record<string, number> = {};
  const forward: [string, string][] = [];
  const onPath = new Set<string>();
  const done = new Set<string>();
  def.forks.forEach((f: any) =>
    f.work.forEach((w: any) => {
      delete w.position;
    }),
  );
  const ways = (s: FlowElement) => {
    const o = flowOuts(s);
    return flowKind(s) === 'branch' ? [...o.filter((w) => w.key === 'else'), ...o.filter((w) => w.key !== 'else')] : o;
  };
  const walk = (name: string, r: number) => {
    const s = flowState(name, def);
    if (!s || onPath.has(name)) return;
    if (row[name] == null) row[name] = r;
    if (done.has(name)) return;
    done.add(name);
    onPath.add(name);
    let up = 0;
    for (const w of ways(s)) {
      if (!flowState(w.to, def) || onPath.has(w.to)) continue;
      forward.push([name, w.to]);
      walk(w.to, flowKind(s) === 'branch' && w.key !== 'else' ? row[name] - (up += 1 + flowJobReach(flowState(w.to, def))) : w.key === 'error' ? row[name] + 1 : row[name]);
    }
    onPath.delete(name);
  };
  walk('acknowledge', 0);
  const all = flowAll(def);
  const side = (s: FlowElement) => s.name === 'off_topic' || s.name === 'on_failure';
  all.forEach((s) => {
    col[s.name] = 0;
  });
  for (let i = 0; i < all.length; i++) for (const [a, b] of forward) col[b] = Math.max(col[b], col[a] + (flowState(a, def)?.gather === b ? 2 : 1));
  const last = Math.max(1, ...all.filter((s) => s.name !== 'on_success' && !side(s) && done.has(s.name)).map((s) => col[s.name] + 1));
  col.on_success = Math.max(col.on_success || 0, last);
  const taken = new Set<string>();
  let low = 0;
  def.forks
    .filter((f: any) => row[f.name] != null)
    .forEach((f: any) => {
      const reach = flowJobReach(f);
      for (let r = row[f.name] - reach; r <= row[f.name] + reach; r++) {
        taken.add(`${col[f.name] + 1}|${r}`);
        low = Math.max(low, r);
      }
    });
  all
    .filter((s) => !side(s))
    .forEach((s, i) => {
      const c = done.has(s.name) ? col[s.name] : last;
      let r = row[s.name] ?? 1 + i;
      while (taken.has(`${c}|${r}`)) r++;
      taken.add(`${c}|${r}`);
      low = Math.max(low, r);
      s.position = [c * 340, r * 240];
    });
  all.filter(side).forEach((s) => {
    s.position = [s.name === 'off_topic' ? 0 : last * 340, (low + 1) * 240];
  });
  return def;
}

/** Positions for every element: its own, or a tidy layout's when any is missing. */
export function flowWhere(def: FlowDef): (s: FlowElement) => XY {
  const auto = flowAll(def).some((s) => !s.position) ? flowTidy(clone(def)) : null;
  return (s) => {
    const [x, y] = s.position || flowState(s.name, auto)?.position || [0, 0];
    return { x, y };
  };
}

/** A new schema in `d`, named `schema_<n>`; returns its name. */
export const flowNewSchema = (d: FlowDef) => {
  let n = d.schemas.length + 1;
  while (d.schemas.some((s: any) => s.name === `schema_${n}`)) n++;
  const name = `schema_${n}`;
  d.schemas.push({ name, fields: [flowBlankVar()] });
  return name;
};
