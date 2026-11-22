// A call flow (vesper::conversation::ConversationDef) as the editor and the
// state view see it: its elements, where each one leads, the checks the server
// runs (shown where they can be fixed), and a tidy left-to-right layout.
// Ported from the classic app (web/index.html: flowOuts, flowLinks,
// flowProblems, flowExprError, flowValueError, flowTypeProblem, flowTidy…).
// Everything here is pure: it takes the flow (and the tools) it works on.


export type FlowDef = any;
export type FlowElement = any;
export type FlowVar = any;
export type Kind = 'node' | 'branch' | 'fork' | 'gather' | 'ai';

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
};
export const FLOW_JOB = { color: '#c026d3', icon: 'gears', add: 'Job', about: 'One more thing parallel work runs at once' };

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
  job: () => ({ writes: '', tool: '', args: '', prompt: '' }),
  fork: (name: string, more: object = {}) => ({ name, say: '', work: [flowBlank.job()], gather: '', ...more }),
  gather: (name: string, more: object = {}) => ({ name, template: '', calc: '', writes: '', timeout_ms: 0, next: '', ...more }),
  ai: (name: string, more: object = {}) => ({ name, prompt: '', tool: '', writes: '', timeout_ms: 0, next: '', on_error: '', ...more }),
};

/** A new flow: the four required steps, the greeting leading to the goal. */
export const flowSeed = (): FlowDef => ({
  call_turn_budget: 0,
  variables: [],
  branches: [],
  forks: [],
  gathers: [],
  ais: [],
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
  for (const k of ['nodes', 'branches', 'forks', 'gathers', 'ais', 'variables', 'schemas']) if (!Array.isArray(def[k])) def[k] = [];
  if (typeof def.call_turn_budget !== 'number') def.call_turn_budget = 0;
  return def;
}

export const flowKind = (s: FlowElement): Kind => ('paths' in s ? 'branch' : 'work' in s ? 'fork' : 'calc' in s ? 'gather' : 'on_error' in s ? 'ai' : 'node');
export const flowAll = (def: FlowDef): FlowElement[] => [...(def.nodes || []), ...(def.branches || []), ...(def.forks || []), ...(def.gathers || []), ...(def.ais || [])];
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
export const flowMentions = (text: string | undefined) => [...(text || '').matchAll(/@([A-Za-z0-9_]+)/g)].map((m) => m[1]).filter((n) => n !== 'turns_left' && n !== 'current_state');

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
  return [s.next && { key: 'next', to: s.next, when: 'Followed when the AI model has answered' }, s.on_error && { key: 'error', to: s.on_error, when: 'Followed if the AI call fails or takes too long' }].filter(Boolean) as Out[];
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
export const flowJobTitle = (w: any, i: number) => (w.writes ? flowTitle(w.writes) : `Job ${i + 1}`);
export const flowLinkColor = (id: string, def: FlowDef) => {
  const s = flowState(id, def);
  return s ? flowColor(s) : FLOW_JOB.color;
};
/** A link's colours, end to end: a failure line is red all the way. */
export const flowLinkEnds = (l: { key: string; from: string; to: string }, def: FlowDef) => (l.key === 'error' ? { from: '#e11d48', to: '#e11d48' } : { from: flowLinkColor(l.from, def), to: flowLinkColor(l.to, def) });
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
  return k === 'node' ? !flowOutside(s.name) : k === 'branch' || k === 'fork' || !s.next || (k === 'ai' && !s.on_error);
};
/** Still has a way out to fill in. */
export const flowOpenEnd = (s: FlowElement) => {
  const k = flowKind(s);
  return k === 'node' ? !s.next : k === 'branch' ? !s.paths.length || !s.else : k === 'fork' ? !s.gather : !s.next || (k === 'ai' && !s.on_error);
};
/** Can be led to. */
export const flowTakes = (s: FlowElement) => s.name !== 'acknowledge' && s.name !== 'off_topic';
export const flowCanLink = (s: FlowElement, t: FlowElement, def: FlowDef) =>
  s.name !== t.name && flowEar(s) && !flowLinked(s.name, t.name, def) && flowTakes(t) && (flowKind(s) === 'fork' ? flowKind(t) === 'gather' && !s.gather : flowHasRoom(t, def));

/** A way out from `s` to `target`: a step has one, an AI call two; a branch takes a path, then its otherwise, then more paths. */
export function flowJoin(s: FlowElement, target: string) {
  const kind = flowKind(s);
  if (kind === 'node') s.next = target;
  else if (kind === 'fork') s.gather = target;
  else if (kind === 'gather') s.next = target;
  else if (kind === 'ai') {
    if (!s.next) s.next = target;
    else s.on_error = target;
  } else if (kind === 'branch') {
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
  d.ais.forEach((a: any) => {
    if (a.next === was) a.next = to;
    if (a.on_error === was) a.on_error = to;
  });
}

/** Remove elements and every way into them. */
export function flowRemove(d: FlowDef, gone: Set<string>) {
  for (const k of Object.values(FLOW_KINDS)) d[k.list] = d[k.list].filter((x: any) => !gone.has(x.name));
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
  d.ais.forEach((a: any) => {
    if (gone.has(a.next)) a.next = '';
    if (gone.has(a.on_error)) a.on_error = '';
  });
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
  d.forks.forEach((f: any) => {
    f.say = text(f.say);
    f.work.forEach((w: any) => {
      if (w.writes === was) w.writes = to;
      w.args = text(w.args);
      w.prompt = text(w.prompt);
    });
  });
  d.gathers.forEach((g: any) => {
    if (g.writes === was) g.writes = to;
    g.template = text(g.template);
    g.calc = text(g.calc);
  });
  d.ais.forEach((a: any) => {
    if (a.writes === was) a.writes = to;
    a.prompt = text(a.prompt);
  });
}

/** Variables written by work (parallel jobs, a Combine, an AI call), not asked of the caller. */
export const flowComputed = (def: FlowDef, name: string) =>
  def.forks.some((f: any) => f.work.some((w: any) => w.writes === name)) || def.gathers.some((g: any) => g.writes === name) || def.ais.some((a: any) => a.writes === name);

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

/** The HTTP tools a flow may use (only enabled ones count). */
export interface ToolLike {
  name: string;
  enabled: boolean;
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
  const known = (name: string, s: FlowElement, what: string) => {
    if (!vars.has(name)) out.push({ text: `${title(s.name)} ${what} the unknown variable ${name || '(none)'}`, node: s.name });
  };
  const enabled = (name: string) => tools.some((t) => t.enabled && t.name === name);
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
  def.forks.forEach((f: any) => {
    goes(f, f.gather, 'needs a Combine');
    if (!f.work.length) out.push({ text: `${title(f.name)} has no work`, node: f.name });
    f.work.forEach((w: any, i: number) => {
      const before = out.length;
      if (!w.writes) out.push({ text: `${title(f.name)}: job ${i + 1} needs a variable for its result`, node: f.name });
      else {
        known(w.writes, f, 'writes');
        if (written.has(w.writes)) out.push({ text: `Two jobs write ${w.writes}`, node: f.name });
        written.add(w.writes);
      }
      if (!w.tool && !(w.prompt || '').trim()) out.push({ text: `${title(f.name)}: job ${i + 1} needs a tool or a prompt`, node: f.name });
      if (w.tool && !enabled(w.tool)) out.push({ text: `${title(f.name)} uses ${w.tool}, which isn't an enabled tool`, node: f.name });
      [...flowMentions(w.args), ...flowMentions(w.prompt)].forEach((n) => known(n, f, 'reads'));
      out.slice(before).forEach((p) => {
        p.job = i;
      });
    });
  });
  def.gathers.forEach((g: any) => {
    goes(g, g.next, 'say where it goes next');
    if (g.template.trim() && g.calc.trim()) out.push({ text: `${title(g.name)}: a template or a calculation, not both`, node: g.name });
    if (g.template.trim() || g.calc.trim()) {
      known(g.writes, g, 'writes');
      if (written.has(g.writes)) out.push({ text: `Two jobs write ${g.writes}`, node: g.name });
      written.add(g.writes);
    }
    [...flowMentions(g.template), ...flowMentions(g.calc)].forEach((n) => known(n, g, 'reads'));
    if (g.calc.trim()) {
      const e = flowExprError(def, g.calc, 'calc');
      if (e) out.push({ text: `${title(g.name)}: ${e}`, node: g.name });
      else if (g.writes && def.variables.find((v: FlowVar) => v.name === g.writes)?.kind !== 'number') out.push({ text: `${title(g.name)}: a calculation's result needs a number variable`, node: g.name });
    }
  });
  def.ais.forEach((a: any) => {
    goes(a, a.next, 'say where it goes next');
    goes(a, a.on_error, 'say where it goes if it fails');
    if (!a.prompt.trim()) out.push({ text: `${title(a.name)} needs a prompt`, node: a.name });
    known(a.writes, a, 'writes');
    if (written.has(a.writes)) out.push({ text: `Two jobs write ${a.writes}`, node: a.name });
    written.add(a.writes);
    if (a.tool && !enabled(a.tool)) out.push({ text: `${title(a.name)} uses ${a.tool}, which isn't an enabled tool`, node: a.name });
    flowMentions(a.prompt).forEach((n) => known(n, a, 'reads'));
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
  while (todo.length)
    for (const to of onward(todo.pop()!))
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
