import example from './example.fixture.json';
import { clone, flowAll, flowBlankVar, flowExprError, flowLinks, flowProblems, flowSeed, flowTidy, flowTypeProblem, flowValueError, flowRename, flowState } from './model';
import { flowRun, flowRunGraph } from './run';

const ex = () => clone(example as any);

describe('flowProblems', () => {
  it('finds nothing to fix in the built-in example or a new flow', () => {
    expect(flowProblems(ex())).toEqual([]);
    expect(flowProblems(flowSeed())).toEqual([]);
  });

  it('says which required step is missing', () => {
    const d = flowSeed();
    d.nodes = d.nodes.filter((n: any) => n.name !== 'off_topic');
    expect(flowProblems(d).map((p) => p.text)).toContain('The Off topic step is missing');
  });

  it('points at the element to fix', () => {
    const d = flowSeed();
    d.nodes[0].say = 'Hi';
    const p = flowProblems(d).find((x) => x.text.includes('not both'));
    expect(p).toEqual({ text: 'Greeting: pick an instruction or a fixed line, not both', node: 'acknowledge' });
  });

  it('checks tools against the enabled ones', () => {
    const d = ex();
    d.ais[0].tool = 'weather';
    expect(flowProblems(d, []).map((p) => p.text)).toContain("Write pitch uses weather, which isn't an enabled tool");
    expect(flowProblems(d, [{ name: 'weather', enabled: true }]).some((p) => p.text.includes('weather'))).toBe(false);
  });

  it('reports variables without a name or meaning, and unreachable elements', () => {
    const d = flowSeed();
    d.variables.push(flowBlankVar());
    d.branches.push({ name: 'lost', type: 'concrete', paths: [], else: 'on_success', reads: [] });
    const texts = flowProblems(d).map((p) => p.text);
    expect(texts).toContain('Variable 1 needs a name');
    expect(texts).toContain('Say what variable 1 means');
    expect(texts).toContain('Nothing leads to Lost');
    expect(texts).toContain('Lost needs a path');
  });

  it('flags a condition that does not type-check on its path', () => {
    const d = ex();
    d.branches[0].paths[0].if = '@team_size >= "fifty"';
    expect(flowProblems(d).some((p) => p.node === 'team_size_check' && p.text.includes('needs numbers'))).toBe(true);
  });

  it('keeps one way into a step', () => {
    const d = flowSeed();
    d.nodes.push({ ...d.nodes[0], name: 'extra', next: 'on_success' });
    d.nodes[0].next = 'extra';
    d.nodes.find((n: any) => n.name === 'extra').next = 'on_success';
    d.nodes.find((n: any) => n.name === 'off_topic').next = 'extra';
    expect(flowProblems(d).map((p) => p.text)).toContain('Extra has 2 ways in. Lead them through a Combine');
  });
});

describe('flowExprError', () => {
  const d = ex();
  it('accepts well-typed conditions and calculations', () => {
    expect(flowExprError(d, '@team_size >= 50 && @first_name != null', 'cond')).toBeNull();
    expect(flowExprError(d, '(@team_size + 2) * 3', 'calc')).toBeNull();
    expect(flowExprError(d, '!(@team_size < 5)', 'cond')).toBeNull();
  });
  it('explains what is wrong, in words', () => {
    expect(flowExprError(d, '@nope == 1', 'cond')).toBe("@nope isn't a variable");
    expect(flowExprError(d, '@team_size', 'cond')).toBe('@team_size must be compared with something');
    expect(flowExprError(d, '@team_size + 1 > 3', 'cond')).toBe('No arithmetic in a condition: use a calculation for that');
    expect(flowExprError(d, '@team_size > 1', 'calc')).toBe('No comparing in a calculation: use a condition for that');
    expect(flowExprError(d, '@first_name * 2', 'calc')).toBe("@first_name isn't a number");
    expect(flowExprError(d, '(@team_size > 1', 'cond')).toBe('A bracket is never closed');
    expect(flowExprError(d, '@first_name == "x', 'cond')).toBe('This text has no closing quote');
    expect(flowExprError(d, 'null == null', 'cond')).toBe("null can't be compared with null");
    expect(flowExprError(d, '@team_size == 1 2', 'cond')).toBe('An operator is missing between two values');
  });
  it('knows the choices of a label', () => {
    const lab = { ...ex(), variables: [{ ...flowBlankVar(), name: 'plan', kind: 'label', labels: ['basic', 'pro'], description: 'x' }] };
    expect(flowExprError(lab, '@plan == "pro"', 'cond')).toBeNull();
    expect(flowExprError(lab, '@plan == "gold"', 'cond')).toBe(`"gold" isn't one of its choices: basic, pro`);
  });
});

describe('flowValueError and flowTypeProblem', () => {
  const d = { ...flowSeed(), schemas: [{ name: 'person', fields: [{ ...flowBlankVar(), name: 'age', kind: 'number', required: true }] }] };
  it('checks values as the server coerces them', () => {
    expect(flowValueError(d, { ...flowBlankVar(), name: 'n', kind: 'number' }, '42')).toBeNull();
    expect(flowValueError(d, { ...flowBlankVar(), name: 'n', kind: 'number' }, 'x')).toBe('n must be a number');
    expect(flowValueError(d, { ...flowBlankVar(), name: 'l', kind: 'list', item: 'number' }, [1, 'a'])).toBe('l must be a number');
    expect(flowValueError(d, { ...flowBlankVar(), name: 'm', kind: 'map', key: 'number', value: 'string' }, { a: 'x' })).toBe(`"a" can't be a key of m`);
    expect(flowValueError(d, { ...flowBlankVar(), name: 'p', kind: 'custom', schema: 'person' }, {})).toBe('p needs its age');
    expect(flowValueError(d, { ...flowBlankVar(), name: 'p', kind: 'custom', schema: 'person' }, { age: 3, x: 1 })).toBe('p has no field x');
  });
  it('says what a type still needs', () => {
    expect(flowTypeProblem(d, { ...flowBlankVar(), kind: 'label' })).toBe('add choices');
    expect(flowTypeProblem(d, { ...flowBlankVar(), kind: 'custom' })).toBe('pick a schema');
    expect(flowTypeProblem(d, { ...flowBlankVar(), nullable: false })).toBe("it can't be null, so it needs a default");
    expect(flowTypeProblem(d, { ...flowBlankVar(), name: 'n', kind: 'number', default: 'x' })).toBe("its default doesn't fit: n must be a number");
  });
});

describe('layout and links', () => {
  it('lays every element out left to right from the greeting', () => {
    const d = flowTidy(ex());
    for (const s of flowAll(d)) expect(Array.isArray(s.position)).toBe(true);
    const x = (n: string) => flowState(n, d).position[0];
    expect(x('acknowledge')).toBeLessThan(x('get_details'));
    expect(x('get_details')).toBeLessThan(x('on_success'));
  });
  it('runs links through each job of parallel work', () => {
    const links = flowLinks(ex());
    expect(links.some((l) => l.from === 'prepare_pitch' && l.to === 'prepare_pitch::0')).toBe(true);
    expect(links.some((l) => l.from === 'prepare_pitch::1' && l.to === 'combine_pitch')).toBe(true);
  });
  it('renames an element everywhere it is linked from', () => {
    const d = ex();
    flowRename(d, 'team_size_check', 'size_check');
    expect(d.nodes.find((n: any) => n.next === 'size_check')).toBeTruthy();
    expect(flowProblems(d)).toEqual([]);
  });
});

describe('flowRun (the state view)', () => {
  it('follows the call through its events', () => {
    const run = flowRun(ex(), [
      { t: 100, type: 'state_changed', data: { from: 'acknowledge', to: 'get_details', reason: 'They have a minute' } },
      { t: 200, type: 'state_variable_set', data: { name: 'first_name', value: 'Sam' } },
      { t: 300, type: 'state_variable_refused', data: { name: 'team_size', status: 'refused', required: true } },
      { t: 400, type: 'vad_frame', data: {} },
    ]);
    expect(run.at).toBe('get_details');
    expect([...run.seen]).toEqual(['acknowledge', 'get_details']);
    expect(run.values).toEqual({ first_name: 'Sam' });
    expect(run.refused).toEqual({ team_size: 'refused' });
    expect(run.trail.map((r) => r.reason)).toEqual(['The call started', 'They have a minute', 'team_size: refused (required)']);
    const g = flowRunGraph(ex(), run);
    expect(g.nodes.find((n: any) => n.id === 'get_details').data.mode).toBe('now');
    expect(g.nodes.find((n: any) => n.id === 'on_success').data.mode).toBe('idle');
    expect(g.edges.find((e: any) => e.source === 'acknowledge').data.mode).toBe('now');
  });
  it('waits for a call: nothing is current without events', () => {
    const run = flowRun(ex(), []);
    expect(run.at).toBeNull();
    expect(flowRunGraph(ex(), run).nodes.every((n: any) => n.data.mode === '')).toBe(true);
  });
  it('forgets later steps when the call goes back', () => {
    const run = flowRun(ex(), [
      { t: 1, type: 'state_changed', data: { from: 'acknowledge', to: 'get_details' } },
      { t: 2, type: 'state_changed', data: { from: 'get_details', to: 'team_size_check' } },
      { t: 3, type: 'state_changed', data: { from: 'team_size_check', to: 'get_details' } },
    ]);
    expect(run.seen.has('team_size_check')).toBe(false);
  });
});
