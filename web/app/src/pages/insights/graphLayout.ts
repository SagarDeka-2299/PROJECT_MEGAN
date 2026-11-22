// The mind map's shape: which decisions and calls to show (filters), and a
// layered layout by time without a layout library. Time runs left → right:
// every call opens a column, the decisions it prompted stack under it, and
// decisions made without a call (by a person, by consolidation) share a
// column at their time. Tall columns wrap into extra sub-columns, and a long
// history wraps into bands (left → right, then the next band below, like
// lines of text) so a big graph keeps a screen-like shape.

import type { Decision, DecisionGraph } from '../../lib/api';

export interface GraphFilter {
  statuses: string[];
  kinds: string[];
  /** '' = every category. */
  category: string;
  /** Draw the verdict edges from later calls. */
  evaluations: boolean;
}

export const DEFAULT_FILTER: GraphFilter = {
  statuses: ['active', 'proposed', 'superseded', 'reverted', 'rejected'],
  kinds: ['note', 'setting', 'observation'],
  category: '',
  evaluations: true,
};

/** The graph with only the decisions the filter keeps (and the calls and edges that touch them). */
export function filterGraph(g: DecisionGraph, f: GraphFilter): DecisionGraph {
  const decisions = g.decisions.filter((d) => f.statuses.includes(d.status) && f.kinds.includes(d.kind) && (!f.category || d.category === f.category));
  const ids = new Set(decisions.map((d) => d.id));
  const edges = g.edges.filter((e) => ids.has(e.from) && ids.has(e.to));
  const evaluations = f.evaluations ? g.evaluations.filter((e) => ids.has(e.decision_id)) : [];
  const callIds = new Set<string>([...decisions.map((d) => d.call_id).filter((c): c is string => !!c), ...evaluations.map((e) => e.call_id)]);
  const calls = g.calls.filter((c) => callIds.has(c.call_id));
  return { decisions, edges, calls, evaluations };
}

export type GraphCall = DecisionGraph['calls'][number];

export interface LaidNode {
  id: string;
  type: 'decision' | 'call';
  x: number;
  y: number;
  column: number;
  decision?: Decision;
  call?: GraphCall;
}

export interface LaidEdge {
  id: string;
  source: string;
  target: string;
  kind: 'relation' | 'prompted' | 'evaluation';
  label: string;
  relation?: string;
  verdict?: string;
}

export interface LayoutOptions {
  columnWidth: number;
  callHeight: number;
  decisionHeight: number;
  gap: number;
  /** Decisions per (sub-)column before it wraps. */
  maxPerColumn: number;
  /** Space between bands. */
  bandGap: number;
  /** Width / height the map aims for by wrapping time into bands (0: one long strip). */
  aspect: number;
}

export const LAYOUT: LayoutOptions = { columnWidth: 280, callHeight: 104, decisionHeight: 96, gap: 18, maxPerColumn: 6, bandGap: 72, aspect: 2.2 };

/** Node id of a call (decision ids are used as they are). */
export const callNodeId = (callId: string) => `call:${callId}`;

/** Lay the graph out: positions for every node, and the edges to draw. */
export function layoutGraph(g: DecisionGraph, o: LayoutOptions = LAYOUT): { nodes: LaidNode[]; edges: LaidEdge[]; width: number; height: number } {
  const callById = new Map(g.calls.map((c) => [c.call_id, c]));
  const byCall = new Map<string, Decision[]>();
  const free: Decision[] = [];
  for (const d of g.decisions) {
    if (d.call_id && callById.has(d.call_id)) {
      const list = byCall.get(d.call_id) ?? [];
      list.push(d);
      byCall.set(d.call_id, list);
    } else free.push(d);
  }
  // Columns in time order: each call opens one; free decisions in a row share one.
  type Event = { t: number; call?: GraphCall; decision?: Decision };
  const events: Event[] = [...g.calls.map((c) => ({ t: c.started_at_ms, call: c })), ...free.map((d) => ({ t: d.created_at_ms, decision: d }))];
  events.sort((a, b) => a.t - b.t || (a.call ? 0 : 1) - (b.call ? 0 : 1) || (a.call?.call_id ?? a.decision!.id).localeCompare(b.call?.call_id ?? b.decision!.id));
  const columns: { call?: GraphCall; decisions: Decision[] }[] = [];
  for (const e of events) {
    if (e.call) columns.push({ call: e.call, decisions: [...(byCall.get(e.call.call_id) ?? [])].sort((a, b) => a.created_at_ms - b.created_at_ms || a.id.localeCompare(b.id)) });
    else {
      const last = columns.at(-1);
      if (last && !last.call) last.decisions.push(e.decision!);
      else columns.push({ decisions: [e.decision!] });
    }
  }
  // Each time column, with the sub-columns its decisions wrap into and its height.
  const groups = columns.map((c) => {
    const n = c.decisions.length;
    const sub = Math.max(1, Math.ceil(n / o.maxPerColumn));
    const height = (c.call ? o.callHeight + o.gap : 0) + Math.min(n, o.maxPerColumn) * (o.decisionHeight + o.gap);
    return { ...c, sub, height };
  });
  const totalCols = groups.reduce((a, g2) => a + g2.sub, 0);
  const bandHeight = Math.max(o.callHeight + o.gap, ...groups.map((g2) => g2.height)) + o.bandGap;
  // Bands of about `perBand` columns, so the whole map is roughly `aspect` wide (a long history reads like lines of text).
  const perBand = o.aspect > 0 ? Math.min(totalCols, Math.max(Math.min(totalCols, 3), Math.ceil(Math.sqrt((totalCols * bandHeight * o.aspect) / o.columnWidth)))) : totalCols;
  const nodes: LaidNode[] = [];
  let col = 0;
  let band = 0;
  let inBand = 0;
  let widest = 0;
  for (const c of groups) {
    if (inBand > 0 && inBand + c.sub > perBand) {
      band += 1;
      inBand = 0;
    }
    const top0 = band * bandHeight;
    let y = top0;
    if (c.call) {
      nodes.push({ id: callNodeId(c.call.call_id), type: 'call', x: inBand * o.columnWidth, y, column: col, call: c.call });
      y += o.callHeight + o.gap;
    }
    const top = y;
    c.decisions.forEach((d, i) => {
      if (i > 0 && i % o.maxPerColumn === 0) {
        col += 1;
        inBand += 1;
        y = top;
      }
      nodes.push({ id: d.id, type: 'decision', x: inBand * o.columnWidth, y, column: col, decision: d });
      y += o.decisionHeight + o.gap;
    });
    col += 1;
    inBand += 1;
    widest = Math.max(widest, inBand);
  }
  const width = widest * o.columnWidth;
  const height = groups.length ? (band + 1) * bandHeight - o.bandGap : 0;

  const shown = new Set(nodes.map((n) => n.id));
  const edges: LaidEdge[] = [];
  for (const d of g.decisions) {
    if (d.call_id && shown.has(callNodeId(d.call_id))) edges.push({ id: `p:${d.id}`, source: callNodeId(d.call_id), target: d.id, kind: 'prompted', label: '' });
  }
  for (const e of g.edges) {
    if (shown.has(e.from) && shown.has(e.to)) edges.push({ id: `r:${e.from}:${e.to}:${e.relation}`, source: e.from, target: e.to, kind: 'relation', label: e.relation, relation: e.relation });
  }
  for (const e of g.evaluations) {
    const src = callNodeId(e.call_id);
    if (shown.has(src) && shown.has(e.decision_id)) edges.push({ id: `e:${e.call_id}:${e.decision_id}`, source: src, target: e.decision_id, kind: 'evaluation', label: e.verdict, verdict: e.verdict });
  }
  return { nodes, edges, width, height };
}

/** Everything the side panel says about a decision: its verdicts and relations. */
export function decisionContext(g: DecisionGraph, id: string) {
  const byId = new Map(g.decisions.map((d) => [d.id, d]));
  return {
    evaluations: g.evaluations.filter((e) => e.decision_id === id).sort((a, b) => b.created_at_ms - a.created_at_ms),
    /** This decision refines/supersedes/… these (older) ones. */
    outgoing: g.edges.filter((e) => e.from === id).map((e) => ({ relation: e.relation, decision: byId.get(e.to) })),
    /** These (newer) decisions refine/supersede/… this one. */
    incoming: g.edges.filter((e) => e.to === id).map((e) => ({ relation: e.relation, decision: byId.get(e.from) })),
  };
}

/** Everything the side panel says about a call: what it prompted and what it judged. */
export function callContext(g: DecisionGraph, callId: string) {
  const byId = new Map(g.decisions.map((d) => [d.id, d]));
  return {
    prompted: g.decisions.filter((d) => d.call_id === callId),
    judged: g.evaluations.filter((e) => e.call_id === callId).map((e) => ({ ...e, decision: byId.get(e.decision_id) })),
  };
}
