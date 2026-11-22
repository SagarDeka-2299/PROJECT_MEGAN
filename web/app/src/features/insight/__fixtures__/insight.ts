// Realistic insight answers (decision graph, playbook, reflections, jobs,
// one call's insight) for tests and design checks. Never imported by the app.

import type { Decision, DecisionGraph, Job } from '../../../lib/api';

const T0 = Date.UTC(2026, 9, 1, 9, 0);
const HOUR = 3_600_000;

const NOTES: [string, string, string][] = [
  ['Acknowledge frustration first', 'When a caller sounds frustrated, acknowledge it in one short sentence before answering.', 'empathy'],
  ['Today’s hours only', 'When asked about opening hours, give today’s hours first and offer the rest.', 'brevity'],
  ['Confirm party size', 'Repeat the party size back before booking a table.', 'accuracy'],
  ['Short lists', 'Offer at most three options at a time, then ask which one fits.', 'brevity'],
  ['Pause for cut-ins', 'Stop listing when the caller starts speaking; answer what they said.', 'turn_taking'],
  ['Spell names back', 'Spell an unusual booking name back letter by letter.', 'accuracy'],
  ['Warm close', 'End by summarising what was agreed in one sentence.', 'tone'],
  ['Refund path', 'For refund requests, explain the manager callback and its timing.', 'knowledge'],
  ['Allergen caution', 'Never promise a dish is allergen-free; say the kitchen will confirm.', 'knowledge'],
  ['Calm tone', 'Keep a calm, even tone with upset callers; avoid exclamations.', 'tone'],
];
const SUMMARIES = [
  'Booked a table for six on Saturday; party size misheard once.',
  'Refund request after a late delivery; caller upset at the start.',
  'Asked for bank holiday hours; VESPER read the whole week.',
  'Allergen question about the risotto.',
  'Moved a booking; the caller interrupted twice.',
  'Asked about private events for thirty people.',
];
const STATUSES = ['active', 'active', 'active', 'superseded', 'reverted', 'proposed', 'rejected'];
const VERDICTS = ['helped', 'helped', 'helped', 'neutral', 'hurt', 'unclear'];
const RELS = ['refines', 'extends', 'supersedes'];

function rng(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export function decision(p: Partial<Decision> & { id: string }): Decision {
  return {
    title: 'A note',
    kind: 'note',
    change: { note: 'Be brief.' },
    rationale: 'Line 4: the caller asked twice.',
    category: 'brevity',
    priority: 2,
    status: 'active',
    source: 'reflection',
    call_id: null,
    created_at_ms: T0,
    updated_at_ms: T0,
    status_note: null,
    score: 0,
    evaluations: 0,
    ...p,
  };
}

/** A decision graph with `calls` calls (about 2.5 nodes per call). */
export function makeGraph(calls = 8, seed = 3): DecisionGraph {
  const r = rng(seed);
  const g: DecisionGraph = { decisions: [], edges: [], calls: [], evaluations: [] };
  let n = 0;
  for (let i = 0; i < calls; i++) {
    const call_id = `call-${String(i).padStart(3, '0')}`;
    const started = T0 + i * 7 * HOUR;
    g.calls.push({ call_id, started_at_ms: started, summary: SUMMARIES[i % SUMMARIES.length], quality: Math.round(45 + r() * 50), sentiment: Math.round((r() * 1.4 - 0.6) * 100) / 100 });
    // Later calls judge earlier active decisions.
    for (const d of g.decisions.filter((x) => x.status === 'active').slice(-3)) {
      if (r() < 0.6) g.evaluations.push({ decision_id: d.id, call_id, verdict: VERDICTS[Math.floor(r() * VERDICTS.length)], evidence: `line ${1 + Math.floor(r() * 9)}: the caller ${r() < 0.5 ? 'calmed down after the acknowledgement' : 'still had to repeat the date'}`, created_at_ms: started + HOUR });
    }
    const k = r() < 0.25 ? 0 : 1 + Math.floor(r() * 2);
    for (let j = 0; j < k; j++) {
      const [title, note, category] = NOTES[n % NOTES.length];
      const id = `d_${String(++n).padStart(4, '0')}`;
      const setting = r() < 0.12;
      const d = decision({
        id,
        title: setting ? 'Shorter wait before a backchannel' : title,
        kind: setting ? 'setting' : r() < 0.08 ? 'observation' : 'note',
        change: setting ? { path: 'blueprint.filler_after_ms', from: 1200, to: 900 } : { note },
        rationale: `Line ${2 + j}: ${setting ? 'the caller waited 1.4 s in silence twice' : 'the caller repeated themselves'}.`,
        category: setting ? 'latency' : category,
        priority: 1 + Math.floor(r() * 3),
        status: STATUSES[Math.floor(r() * STATUSES.length)],
        call_id,
        created_at_ms: started + 2 * HOUR + j * 60_000,
        updated_at_ms: started + 3 * HOUR,
      });
      if (d.status === 'superseded') d.status_note = `superseded by a newer note after call ${call_id}`;
      if (d.status === 'reverted') d.status_note = 'hurt in later calls (score -2 over 3 calls)';
      g.decisions.push(d);
      const older = g.decisions.slice(0, -1);
      if (older.length && r() < 0.45) g.edges.push({ from: id, to: older[Math.floor(r() * older.length)].id, relation: RELS[Math.floor(r() * RELS.length)], created_at_ms: d.created_at_ms });
    }
    if (i % 9 === 8) {
      const id = `d_${String(++n).padStart(4, '0')}`;
      g.decisions.push(decision({ id, title: 'Merged brevity notes', change: { note: 'Keep answers to two sentences unless asked for more.' }, source: 'consolidation', category: 'brevity', priority: 1, created_at_ms: started + 5 * HOUR }));
    }
  }
  for (const d of g.decisions) {
    const ev = g.evaluations.filter((e) => e.decision_id === d.id);
    d.evaluations = ev.length;
    d.score = ev.filter((e) => e.verdict === 'helped').length - ev.filter((e) => e.verdict === 'hurt').length;
  }
  return g;
}

export const GRAPH = makeGraph(8);

export function playbook() {
  const notes = GRAPH.decisions.filter((d) => d.status === 'active' && d.kind === 'note');
  return { notes, prompt: `Lessons from your earlier calls (follow them unless the caller asks otherwise):${notes.map((n) => `\n- ${n.change.note}`).join('')}` };
}

export const PROPOSALS: Decision[] = [
  decision({ id: 'd_p1', title: 'Shorter wait before a backchannel', kind: 'setting', change: { path: 'blueprint.filler_after_ms', from: 1200, to: 900 }, rationale: 'Lines 3 and 7: 1.4 s of silence before VESPER said anything.', category: 'latency', status: 'proposed', call_id: 'call-004' }),
  decision({ id: 'd_p2', title: 'Offer the callback number', change: { note: 'When a manager must call back, offer to confirm the caller’s number.' }, category: 'knowledge', status: 'proposed', call_id: 'call-005' }),
];

export const REFLECTIONS = [
  {
    call_id: 'call-004',
    created_at_ms: T0 + 30 * HOUR,
    model: 'gpt-4.1',
    triage: { reflect: true, severity: 2, categories: ['empathy', 'latency'], reason: 'The caller was upset and waited in silence twice.', source: 'system1' },
    body: {
      summary: 'VESPER answered correctly but too slowly and without acknowledging the frustration.',
      went_well: ['Found the order quickly', 'Explained the refund path clearly'],
      went_wrong: ['1.4 s silences before answers (lines 3, 7)', 'No acknowledgement of the frustration (line 2)'],
      root_causes: ['filler_after_ms is longer than the LLM’s first token on long prompts'],
      evaluations: [{ decision_id: 'd_0001', verdict: 'helped', evidence: 'line 5: caller calmed down' }],
      decisions: [
        { action: 'add_note', title: 'Acknowledge frustration first', note: 'When a caller sounds frustrated, acknowledge it in one short sentence before answering.', category: 'empathy' },
        { action: 'propose_setting', title: 'Shorter wait before a backchannel', path: 'blueprint.filler_after_ms', to: 900 },
      ],
    },
    skipped: null,
  },
  { call_id: 'call-003', created_at_ms: T0 + 22 * HOUR, model: 'none', triage: { reflect: false, severity: 0, categories: [], reason: 'measured quality 88/100, 0 issues', source: 'metrics' }, body: null, skipped: 'not worth a reflection: measured quality 88/100, 0 issues' },
];

export function job(p: Partial<Job> & { id: number }): Job {
  return { kind: 'insight.analyze', key: 'call-001', payload: {}, status: 'done', priority: 0, attempts: 1, max_attempts: 5, run_after_ms: T0, lease_until_ms: null, last_error: null, result: { quality: 81 }, created_at_ms: T0, updated_at_ms: T0 + 4000, finished_at_ms: T0 + 4000, ...p };
}

export const JOBS = {
  jobs: [
    job({ id: 14, kind: 'insight.reflect', key: 'call-007', status: 'queued', attempts: 0, finished_at_ms: null, result: null, run_after_ms: T0 + 60_000 }),
    job({ id: 13, kind: 'insight.analyze', key: 'call-007', status: 'running', attempts: 1, finished_at_ms: null, result: null, lease_until_ms: T0 + 120_000 }),
    job({ id: 12, kind: 'insight.analyze', key: 'call-006', status: 'dead', attempts: 5, last_error: 'llm: HTTP 429 Too Many Requests', finished_at_ms: T0 + 9000, result: null }),
    job({ id: 11, kind: 'insight.consolidate', key: 'playbook', status: 'done', result: { before: 14, after: 10, merged: ['d_0002', 'd_0004'] } }),
    job({ id: 10, kind: 'insight.analyze', key: 'call-005', status: 'cancelled', attempts: 0, finished_at_ms: T0 + 1000, result: null }),
  ] as Job[],
  stats: { by_status: { queued: 1, running: 1, done: 41, dead: 1, cancelled: 1 }, by_kind: { 'insight.analyze': { done: 30, running: 1, dead: 1, cancelled: 1 }, 'insight.reflect': { done: 9, queued: 1 }, 'insight.consolidate': { done: 2 } }, oldest_due_ms: T0 + 60_000 },
};

/** `/api/insight/calls/<id>` for one analysed call. */
export function callInsight(id = 'call-004') {
  const lines = [
    ['Hi, my delivery was an hour late and the food was cold.', -0.6, 'frustration', 0.7],
    ['Order 4471.', -0.2, 'impatience', 0.4],
    ['Yes, that one. Can I get a refund?', -0.3, 'impatience', 0.5],
    ['How long will that take?', -0.1, 'confusion', 0.3],
    ['Okay, thanks, that helps.', 0.4, 'gratitude', 0.6],
    ['Great, bye.', 0.5, 'joy', 0.5],
  ] as const;
  return {
    fact: { call_id: id, started_at_ms: T0, duration_ms: 182_000, channel: 'phone', quality: 63, judged_quality: 70, sentiment_avg: -0.05, outcome: 'resolved', csat: 3.8, summary: 'Refund request after a late delivery.' },
    metrics: { user_turns: 6, agent_turns: 6, interruptions: 1, response_ms_avg: 1320, errors: 0 },
    quality: {
      score: 63,
      parts: [
        { name: 'responsiveness', score: 48, weight: 0.3, why: 'median answer delay 1.4 s (p95 2.9 s)' },
        { name: 'turn_taking', score: 75, weight: 0.2, why: '1 interruption in 6 turns' },
        { name: 'reliability', score: 100, weight: 0.2, why: 'no errors or failovers' },
        { name: 'mood', score: 52, weight: 0.3, why: 'started frustrated, ended positive' },
      ],
    },
    mood: { average: -0.05, start: -0.6, end: 0.5, min: -0.6, max: 0.5, dominant_emotion: 'impatience', emotions: { frustration: 1, impatience: 2, confusion: 1, gratitude: 1, joy: 1 }, source: 'system1' },
    affect: lines.map(([text, sentiment, emotion, intensity], i) => ({ index: i * 2, text, at_ms: i * 28_000 + 3000, sentiment, emotion, intensity, source: 'system1' })),
    analysis: {
      summary: 'The caller asked for a refund for a late, cold delivery; VESPER found the order and arranged a manager callback.',
      user_intent: 'get a refund for a late delivery',
      outcome: 'resolved',
      resolved: true,
      quality: 70,
      csat: 3.8,
      topics: ['refund', 'order status'],
      issues: [
        { kind: 'latency', turn: 3, detail: '1.4 s silence before the refund answer', source: 'metrics' },
        { kind: 'tone', turn: 1, detail: 'did not acknowledge the frustration', source: 'model' },
      ],
      highlights: ['Found the order from the number alone'],
      emotion_arc: 'frustrated → calmer → grateful',
      follow_ups: ['Manager to call back about the refund within 24 h'],
      model: 'gpt-4.1-mini',
    },
    reflection: REFLECTIONS[0],
    decisions: [PROPOSALS[0], decision({ id: 'd_0001', title: 'Acknowledge frustration first', change: { note: NOTES[0][1] }, category: 'empathy', call_id: id })],
  };
}
