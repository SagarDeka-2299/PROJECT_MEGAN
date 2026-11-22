// Where a call has been in its flow, from the call's events (classic stateRun,
// stateGraph). Pure, so Live, History and the tests share it.

import { clone, flowAll, flowJobNodes, flowLinkEnds, flowLinked, flowLinks, flowNormal, flowRoom, flowState, flowTitle, flowWhere, type FlowDef, type Link } from './model';

export interface FlowEvent {
  t: number;
  type: string;
  data: any;
}

export interface TrailItem {
  t: number;
  to: string;
  reason: string;
  note?: boolean;
  bad?: boolean;
}

export interface Run {
  at: string | null;
  seen: Set<string>;
  links: Set<string>;
  last: string | null;
  values: Record<string, unknown>;
  refused: Record<string, string>;
  trail: TrailItem[];
  ended: any;
  work: Record<string, boolean>;
}

/** The events a flow's state view reads (all others are ignored). */
export const STATE_EVENTS = new Set(['state_variable_set', 'state_changed', 'conversation_ended', 'state_work', 'state_variable_refused', 'state_variable_cleared', 'state_corrected', 'state_read_back', 'state_confirmed']);

/** Replay `events` over `def`: the step the call is in, what it went through, the values it learned. */
/** `started`: the call is under way (default: there are events). */
export function flowRun(def: FlowDef | null, events: FlowEvent[], started = events.length > 0): Run {
  const run: Run = { at: def && started ? 'acknowledge' : null, seen: new Set(), links: new Set(), last: null, values: {}, refused: {}, trail: [], ended: null, work: {} };
  if (run.at) {
    run.seen.add(run.at);
    run.trail.push({ t: 0, to: run.at, reason: 'The call started' });
  }
  const note = (t: number, text: string, bad?: boolean) => run.trail.push({ t, to: run.at || '', reason: text, note: true, bad });
  for (const { t, type, data } of events) {
    if (!STATE_EVENTS.has(type) || !data) continue;
    if (type === 'state_variable_set') {
      run.values[data.name] = data.value;
      delete run.refused[data.name];
    } else if (type === 'state_variable_refused') {
      run.refused[data.name] = data.status;
      delete run.values[data.name];
      note(t, `${data.name}: ${data.status}${data.required ? ' (required)' : ''}`, data.required);
    } else if (type === 'state_variable_cleared') {
      delete run.values[data.name];
      delete run.refused[data.name];
    } else if (type === 'state_work') {
      run.work[data.name] = data.ok;
      note(t, `${data.name}: ${data.reused ? 'unchanged, kept' : data.ok ? `done in ${data.ms} ms` : 'failed'}`, !data.ok);
    } else if (type === 'state_read_back') note(t, `Read back: ${data.text}`);
    else if (type === 'state_confirmed') note(t, 'The caller confirmed');
    else if (type === 'state_corrected') note(t, `${data.name} changed to ${data.new}${data.back_to ? `, back to ${flowTitle(data.back_to)}` : ''}`);
    else if (type === 'conversation_ended') run.ended = data;
    else if (type === 'state_changed') {
      // Going back: what came after no longer counts as visited.
      const back = run.trail.findIndex((r) => !r.note && r.to === data.to);
      if (back >= 0 && data.from !== 'off_topic' && data.to !== 'off_topic')
        run.trail
          .slice(back + 1)
          .filter((r) => !r.note)
          .forEach((r) => run.seen.delete(r.to));
      def?.forks?.find((f: any) => f.name === data.to)?.work.forEach((w: any) => delete run.work[w.writes]);
      run.at = data.to;
      run.seen.add(data.to);
      run.last = `${data.from}>${data.to}`;
      run.links.add(run.last);
      run.trail.push({ t, to: data.to, reason: data.reason || '' });
    }
  }
  return run;
}

/** The nodes and edges of the state view: every element and link, marked idle, seen or now. */
export function flowRunGraph(input: FlowDef | null, run: Run) {
  if (!input) return { nodes: [] as any[], edges: [] as any[], links: [] as Link[] };
  const def = flowRoom(flowNormal(clone(input)));
  const all = flowAll(def);
  const moving = !!run.at;
  const base: Link[] = flowLinks(def);
  // Moves the flow doesn't draw: out of turns, off topic and back.
  for (const k of run.links) {
    const [from, to] = k.split('>');
    if (flowState(from, def) && flowState(to, def) && !flowLinked(from, to, def) && !base.some((p) => p.from === from && p.to === to))
      base.push({ from, to, key: `x${to}`, when: 'A move outside the drawn flow, such as off topic or out of turns', bend: 0 });
  }
  const links = base.map((p) => ({ ...p, bend: base.some((o) => o.from === p.to && o.to === p.from) ? 44 : p.bend || 0 }));
  const where = flowWhere(def);
  // A job: not reached yet, running, or how it ended.
  const jobMode = (f: any, w: any) => (!moving ? '' : !run.seen.has(f.name) ? 'idle' : w.writes in run.work ? (run.work[w.writes] ? 'seen' : 'seen bad') : run.at === f.name && !run.ended ? 'now' : 'idle');
  const jobs = flowJobNodes(def, where, (f, w) => ({ links, mode: jobMode(f, w) }));
  const modes: Record<string, string> = Object.fromEntries(jobs.map((n: any) => [n.id, n.data.mode]));
  const nodes = [
    ...all.map((s) => ({ id: s.name, type: 'state', position: where(s), data: { state: s, def, links, mode: s.name === run.at && !run.ended ? 'now' : run.seen.has(s.name) ? 'seen' : moving ? 'idle' : '' } })),
    ...jobs,
  ];
  const linkMode = (l: Link) => {
    const id = `${l.from}>${l.to}`;
    if (l.to in modes) return modes[l.to].split(' ')[0];
    if (l.from in modes) return run.seen.has(l.to) && modes[l.from].startsWith('seen') ? 'seen' : moving ? 'idle' : '';
    return id === run.last && !run.ended ? 'now' : run.links.has(id) ? 'seen' : moving ? 'idle' : '';
  };
  const edges = links.map((l) => ({ id: `${l.from}|${l.key}`, source: l.from, target: l.to, type: 'link', data: { bend: l.bend, when: l.when, ...flowLinkEnds(l, def), mode: linkMode(l) } }));
  return { nodes, edges, links };
}

/** Is this a flow definition (not an empty record)? */
export const isFlow = (f: any): boolean => !!f && Array.isArray(f.nodes) && f.nodes.length > 0;

