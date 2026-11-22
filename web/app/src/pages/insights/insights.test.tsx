import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { GRAPH, JOBS, makeGraph, playbook, PROPOSALS, REFLECTIONS, decision, job } from '../../features/insight/__fixtures__/insight';
import { actionsFor, decisionText, settingChange, verdictCounts } from '../../features/insight/decisions';
import { installDomStubs } from '../../features/insight/testing';
import { api } from '../../lib/api';
import { connection } from '../../lib/connection';
import { callContext, callNodeId, decisionContext, DEFAULT_FILTER, filterGraph, LAYOUT, layoutGraph } from './graphLayout';
import InsightsPage, { tabOf } from './InsightsPage';
import { patchJobs, resultSummary } from './JobsTab';
import { toFlow } from './MindMapTab';

beforeAll(installDomStubs);
afterEach(() => {
  vi.restoreAllMocks();
  connection.state = { ...connection.state, control: false, topics: {} };
});

function overlaps(nodes: { x: number; y: number; type: string }[]) {
  const box = (n: { x: number; y: number; type: string }) => ({ x0: n.x, x1: n.x + 248, y0: n.y, y1: n.y + (n.type === 'call' ? LAYOUT.callHeight : LAYOUT.decisionHeight) });
  for (let i = 0; i < nodes.length; i++)
    for (let j = i + 1; j < nodes.length; j++) {
      const a = box(nodes[i]);
      const b = box(nodes[j]);
      if (a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1) return true;
    }
  return false;
}

describe('the decision graph layout', () => {
  it('runs left to right by time, decisions under the call that prompted them', () => {
    const { nodes, edges } = layoutGraph(GRAPH);
    expect(nodes).toHaveLength(GRAPH.decisions.length + GRAPH.calls.length);
    const calls = nodes.filter((n) => n.type === 'call');
    for (let i = 1; i < calls.length; i++) {
      expect(calls[i].column).toBeGreaterThan(calls[i - 1].column);
      expect(calls[i].call!.started_at_ms).toBeGreaterThanOrEqual(calls[i - 1].call!.started_at_ms);
      // Left to right within a band; a later band sits below.
      if (calls[i].y === calls[i - 1].y) expect(calls[i].x).toBeGreaterThan(calls[i - 1].x);
      else expect(calls[i].y).toBeGreaterThan(calls[i - 1].y);
    }
    // As one strip (no bands) the calls simply run left to right.
    const strip = layoutGraph(GRAPH, { ...LAYOUT, aspect: 0 }).nodes.filter((n) => n.type === 'call');
    for (let i = 1; i < strip.length; i++) expect(strip[i].x).toBeGreaterThan(strip[i - 1].x);
    for (const n of nodes.filter((x) => x.type === 'decision' && x.decision!.call_id)) {
      const c = nodes.find((x) => x.id === callNodeId(n.decision!.call_id!))!;
      expect(n.x).toBe(c.x);
      expect(n.y).toBeGreaterThan(c.y);
    }
    expect(overlaps(nodes)).toBe(false);
    // Every decision is tied to its call; relations and verdicts are edges too.
    expect(edges.filter((e) => e.kind === 'prompted')).toHaveLength(GRAPH.decisions.filter((d) => d.call_id).length);
    expect(edges.filter((e) => e.kind === 'relation')).toHaveLength(GRAPH.edges.length);
    expect(edges.filter((e) => e.kind === 'evaluation')).toHaveLength(GRAPH.evaluations.length);
  });

  it('puts decisions made without a call in their own column at their time', () => {
    const t = Date.UTC(2026, 9, 1);
    const g = {
      calls: [
        { call_id: 'a', started_at_ms: t, summary: 'A', quality: 80, sentiment: 0.2 },
        { call_id: 'b', started_at_ms: t + 10_000, summary: 'B', quality: 60, sentiment: -0.2 },
      ],
      decisions: [decision({ id: 'd1', call_id: 'a', created_at_ms: t + 1 }), decision({ id: 'm1', source: 'consolidation', created_at_ms: t + 5_000 }), decision({ id: 'm2', source: 'user', created_at_ms: t + 6_000 }), decision({ id: 'd2', call_id: 'b', created_at_ms: t + 10_001 })],
      edges: [{ from: 'm1', to: 'd1', relation: 'supersedes', created_at_ms: t + 5_000 }],
      evaluations: [{ decision_id: 'd1', call_id: 'b', verdict: 'helped', evidence: 'line 2', created_at_ms: t + 10_000 }],
    };
    const { nodes } = layoutGraph(g);
    const col = (id: string) => nodes.find((n) => n.id === id)!.column;
    expect(col('call:a')).toBe(0);
    expect(col('d1')).toBe(0);
    expect(col('m1')).toBe(1);
    expect(col('m2')).toBe(1);
    expect(col('call:b')).toBe(2);
    expect(decisionContext(g, 'd1')).toMatchObject({ incoming: [{ relation: 'supersedes' }], evaluations: [{ verdict: 'helped' }] });
    expect(callContext(g, 'b').judged[0].decision?.id).toBe('d1');
  });

  it('keeps a screen-like shape with 200+ nodes (tall columns and long histories wrap)', () => {
    const big = makeGraph(90, 11);
    const total = big.decisions.length + big.calls.length;
    expect(total).toBeGreaterThan(200);
    const crowded = { ...big, decisions: [...big.decisions, ...Array.from({ length: 14 }, (_, i) => decision({ id: `x${i}`, call_id: big.calls[0].call_id, created_at_ms: big.calls[0].started_at_ms + i }))] };
    const { nodes, height, width } = layoutGraph(crowded);
    expect(overlaps(nodes)).toBe(false);
    expect(width / height).toBeGreaterThan(1);
    expect(width / height).toBeLessThan(5);
    // The crowded call's 14 decisions wrap into 3 sub-columns of at most 6.
    const crowd = nodes.filter((n) => n.decision?.id.startsWith('x'));
    expect(new Set(crowd.map((n) => n.column)).size).toBeGreaterThanOrEqual(3);
    const flow = toFlow(crowded, { muted: '#888', grid: '#ccc', success: 'green', error: 'red', info: 'blue', accent: 'violet' });
    expect(flow.nodes).toHaveLength(nodes.length);
    expect(flow.edges.find((e) => e.label === 'hurt')?.style?.stroke).toBe('red');
    expect(flow.edges.find((e) => e.label === 'helped')?.style?.stroke).toBe('green');
  });

  it('filters by status, kind and category', () => {
    const only = filterGraph(GRAPH, { ...DEFAULT_FILTER, statuses: ['active'] });
    expect(only.decisions.every((d) => d.status === 'active')).toBe(true);
    const ids = new Set(only.decisions.map((d) => d.id));
    expect(only.edges.every((e) => ids.has(e.from) && ids.has(e.to))).toBe(true);
    expect(only.calls.every((c) => only.decisions.some((d) => d.call_id === c.call_id) || only.evaluations.some((e) => e.call_id === c.call_id))).toBe(true);
    expect(filterGraph(GRAPH, { ...DEFAULT_FILTER, evaluations: false }).evaluations).toHaveLength(0);
    expect(filterGraph(GRAPH, { ...DEFAULT_FILTER, kinds: ['setting'] }).decisions.every((d) => d.kind === 'setting')).toBe(true);
    expect(filterGraph(GRAPH, { ...DEFAULT_FILTER, category: 'empathy' }).decisions.every((d) => d.category === 'empathy')).toBe(true);
  });
});

describe('decisions in words', () => {
  it('says what a decision changes and what can be done with it', () => {
    expect(settingChange({ path: 'blueprint.filler_after_ms', from: 1200, to: 900 })).toBe('filler_after_ms 1200 → 900');
    expect(settingChange({ path: 'tts.speed', to: 1.1 })).toBe('speed → 1.1');
    expect(decisionText(PROPOSALS[1])).toMatch(/call back/);
    expect(actionsFor('proposed')).toEqual(['accept', 'reject']);
    expect(actionsFor('active')).toEqual(['revert']);
    expect(actionsFor('superseded')).toEqual(['restore']);
    const counts = verdictCounts([
      { decision_id: 'a', verdict: 'helped' },
      { decision_id: 'a', verdict: 'hurt' },
      { decision_id: 'a', verdict: 'helped' },
    ]);
    expect(counts.get('a')).toEqual({ helped: 2, hurt: 1, neutral: 0, unclear: 0 });
  });

  it('summarises job results and patches jobs from live events', () => {
    expect(resultSummary({ before: 14, after: 10, merged: ['a', 'b'] })).toBe('before 14 · after 10 · merged 2');
    expect(resultSummary({ summary: 'Reflected.' })).toBe('Reflected.');
    const patched = patchJobs(JOBS.jobs, { id: 13, status: 'done', attempts: 1, error: null });
    expect(patched.find((j) => j.id === 13)!.status).toBe('done');
    expect(patchJobs(JOBS.jobs, undefined)).toBe(JOBS.jobs);
  });

  it('reads the tab from the address', () => {
    expect(tabOf(['graph', 'd_1'])).toBe('graph');
    expect(tabOf([])).toBe('playbook');
    expect(tabOf(['nope'])).toBe('playbook');
  });
});

describe('the Insights page', () => {
  const withControl = () => {
    connection.state = { ...connection.state, control: true };
  };

  it('shows the playbook, its prompt, and adds a note over the socket', async () => {
    withControl();
    vi.spyOn(api, 'playbook').mockResolvedValue(playbook());
    vi.spyOn(api, 'graph').mockResolvedValue(GRAPH);
    const rpc = vi.spyOn(connection, 'rpc').mockResolvedValue({ id: 'd_new' });
    render(<InsightsPage parts={['playbook']} />);
    const first = playbook().notes[0];
    expect((await screen.findAllByText(first.change.note))[0]).toBeInTheDocument();
    expect(screen.getByText(/Show the exact prompt text/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Add note' }));
    fireEvent.change(screen.getByLabelText('The note'), { target: { value: 'Say the price before the options.' } });
    fireEvent.change(screen.getByLabelText('Category'), { target: { value: 'clarity' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    await waitFor(() => expect(rpc).toHaveBeenCalledWith('insight.note.add', { note: 'Say the price before the options.', category: 'clarity', priority: 2, why: '' }));
  });

  it('hides changes without control', async () => {
    vi.spyOn(api, 'playbook').mockResolvedValue(playbook());
    vi.spyOn(api, 'graph').mockResolvedValue(GRAPH);
    render(<InsightsPage parts={['playbook']} />);
    await screen.findAllByText(playbook().notes[0].change.note);
    expect(screen.queryByRole('button', { name: 'Add note' })).toBeNull();
    expect(screen.getByText(/Read-only/)).toBeInTheDocument();
  });

  it('accepts a setting proposal with a reason', async () => {
    withControl();
    vi.spyOn(api, 'decisions').mockResolvedValue({ decisions: PROPOSALS });
    const rpc = vi.spyOn(connection, 'rpc').mockResolvedValue({});
    render(<InsightsPage parts={['proposals']} />);
    expect(await screen.findByText('filler_after_ms 1200 → 900')).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'Accept' })[0]);
    const dialog = await screen.findByRole('dialog');
    fireEvent.change(within(dialog).getByLabelText('Reason (optional)'), { target: { value: 'tested on staging' } });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Accept' }));
    await waitFor(() => expect(rpc).toHaveBeenCalledWith('insight.decide', { id: 'd_p1', action: 'accept', why: 'tested on staging' }));
  });

  it('shows reflections with triage, verdicts and skipped calls', async () => {
    withControl();
    vi.spyOn(api, 'reflections').mockResolvedValue({ reflections: REFLECTIONS });
    vi.spyOn(api, 'decisions').mockResolvedValue({ decisions: GRAPH.decisions });
    const rpc = vi.spyOn(connection, 'rpc').mockResolvedValue({});
    render(<InsightsPage parts={['reflections']} />);
    expect(await screen.findByText(/too slowly and without acknowledging/)).toBeInTheDocument();
    expect(screen.getByText('Notable (2/3)')).toBeInTheDocument();
    expect(screen.getByText(/Skipped: not worth a reflection/)).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'Reflect again' })[0]);
    await waitFor(() => expect(rpc).toHaveBeenCalledWith('insight.reflect', { call_id: 'call-004' }));
    fireEvent.click(screen.getByRole('switch'));
    expect(screen.queryByText(/Skipped: not worth/)).toBeNull();
  });

  it('monitors jobs live: counts, retry and cancel', async () => {
    withControl();
    vi.spyOn(api, 'jobs').mockResolvedValue(JOBS);
    const rpc = vi.spyOn(connection, 'rpc').mockResolvedValue({ retried: true });
    render(<InsightsPage parts={['jobs']} />);
    expect(await screen.findByText('llm: HTTP 429 Too Many Requests')).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'Retry' })[0]);
    await waitFor(() => expect(rpc).toHaveBeenCalledWith('jobs.retry', { id: 12 }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(rpc).toHaveBeenCalledWith('jobs.cancel', { id: 14 }));
    // The live topic replaces the counts.
    act(() => connection.handle({ kind: 'topic', topic: 'jobs', data: { ...JOBS.stats, by_status: { ...JOBS.stats.by_status, done: 99 } } } as any));
    await waitFor(() => expect(screen.getByText('99')).toBeInTheDocument());
    act(() => connection.handle({ kind: 'topic', topic: 'job', data: { id: 14, kind: 'insight.reflect', key: 'call-007', status: 'running', attempts: 1, error: null } } as any));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Cancel' })).toBeNull());
  });

  it('draws the mind map and opens a decision in the side panel', async () => {
    withControl();
    vi.spyOn(api, 'graph').mockResolvedValue(GRAPH);
    const target = GRAPH.decisions.find((d) => d.status === 'active')!;
    const { rerender } = render(<InsightsPage parts={['graph']} />);
    expect(await screen.findByText(/decisions ·/)).toBeInTheDocument();
    rerender(<InsightsPage parts={['graph', target.id]} />);
    const panel = await screen.findByRole('complementary', { name: 'Decision details' });
    expect(within(panel).getByText(target.rationale)).toBeInTheDocument();
    expect(within(panel).getByRole('button', { name: 'Revert' })).toBeInTheDocument();
  });

  it('keeps job fixtures realistic', () => {
    expect(job({ id: 1 }).max_attempts).toBe(5);
  });
});
