import { fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { AiForm, FuncForm } from './aiForms';
import type { FormCtx } from './forms';
import { clone, flowBlank, flowBlankVar, flowEachName, flowLinks, flowProblems, flowRemove, flowRename, flowRenameVar, flowSeed, flowToolArgs, type FlowDef } from './model';

const v = (name: string, kind = 'string', more: object = {}) => ({ ...flowBlankVar(), name, kind, description: name, ...more });

/** A new flow whose greeting leads through `el` to the goal. */
function through(el: any, vars: any[] = []): FlowDef {
  const d = flowSeed();
  d.variables.push(...vars);
  d[el.mode !== undefined ? 'funcs' : 'ais'].push({ ...el, next: 'on_success' });
  d.nodes[0].next = el.name;
  return d;
}
const texts = (d: FlowDef, tools: any[] = []) => flowProblems(d, tools).map((p) => p.text);

describe('System 1 questions', () => {
  const ask = (q: any, more: object = {}) => flowBlank.ai('judge_it', { engine: 'system1', state: 'What they said: @said', questions: [q], ...more });

  it('accepts a full yes-or-no question', () => {
    const d = through(ask({ ...flowBlank.question('yes_no'), question: 'Are they in a hurry?', writes: 'hurry' }), [v('said'), v('hurry', 'label', { labels: ['yes', 'no'] })]);
    expect(texts(d)).toEqual([]);
  });

  it('wants what it looks at, a question, and somewhere to save', () => {
    const d = through(ask({ ...flowBlank.question('yes_no') }, { state: '' }), []);
    const t = texts(d);
    expect(t).toContain('Judge it: say what System 1 looks at');
    expect(t).toContain('Judge it, question 1 is empty');
    expect(t).toContain('Judge it writes the unknown variable (none)');
  });

  it('needs named options that mean something, each its own name', () => {
    const q = { ...flowBlank.question('choice'), question: 'Which plan?', writes: 'plan', options: [{ name: 'Basic plan', means: 'cheap' }, { name: 'pro', means: '' }] };
    const d = through(ask(q), [v('said'), v('plan')]);
    expect(texts(d)).toContain('Judge it, question 1: each option needs a name (letters, digits, _) and what it means');
    q.options = [{ name: 'pro', means: 'x' }, { name: 'pro', means: 'y' }];
    expect(texts(through(ask(q), [v('said'), v('plan')]))).toContain('Judge it, question 1: two options have the same name');
  });

  it('wants every level of a score described', () => {
    const q = { ...flowBlank.question('score'), question: 'How urgent?', writes: 'urgency', options: [{ name: '', means: 'not at all' }, { name: '', means: '' }] };
    expect(texts(through(ask(q), [v('said'), v('urgency', 'number')]))).toContain('Judge it, question 1: describe two or more levels');
  });

  it('checks options made from a list', () => {
    const q = { ...flowBlank.question('choice'), question: 'Which one?', writes: 'pick', options: [{ each: '@plans', name: '@item', means: 'the @item plan' }] };
    expect(texts(through(ask(q), [v('said'), v('pick'), v('plans', 'list')]))).toContain('Judge it, question 1: Use both @item and @index at least once, between the name and the meaning');
    q.options[0].means = 'option @index';
    expect(texts(through(ask(q), [v('said'), v('pick'), v('plans', 'list')]))).toEqual([]);
    expect(flowEachName('@item.name', { name: 'Pro' }, 2)).toBe('Pro');
    expect(flowEachName('option @index', 'x', 3)).toBe('option 3');
  });

  it('does not take the call’s media for variables', () => {
    const d = through(ask({ ...flowBlank.question('box'), question: 'The face', writes: 'face' }, { state: 'Camera: @camera_now' }), [v('face')]);
    expect(texts(d)).toEqual([]);
  });

  it('keeps an LLM prompt with pictures from calling a tool', () => {
    const d = through(flowBlank.ai('look', { prompt: 'What is in @camera_now?', tool: 'search', writes: 'seen' }), [v('seen')]);
    expect(texts(d, [{ name: 'search', enabled: true }])).toContain("Look: a prompt with audio or pictures can't call a tool");
  });

  it('renames a variable a question writes', () => {
    const d = through(ask({ ...flowBlank.question('yes_no'), question: 'Hurry for @said?', writes: 'hurry', sure_writes: 'hurry_sure' }), [v('said')]);
    flowRenameVar(d, 'hurry', 'rushed');
    flowRenameVar(d, 'said', 'words');
    expect(d.ais[0].questions[0]).toMatchObject({ writes: 'rushed', question: 'Hurry for @words?' });
    expect(d.ais[0].state).toBe('What they said: @words');
  });
});

describe('Function steps and tool arguments', () => {
  const tools = [{ name: 'book', enabled: true, description: 'Books a slot', parameters: JSON.stringify({ type: 'object', properties: { when: { type: 'string' }, people: { type: 'integer' }, plan: { enum: ['basic', 'pro'] } }, required: ['when', 'plan'] }) }];

  it('reads a tool’s arguments from its schema, keeping what was given', () => {
    const args = flowToolArgs(tools, 'book', [{ name: 'when', kind: 'string', expr: '@slot' }]);
    expect(args.map((a) => [a.name, a.kind, a.required, a.expr])).toEqual([
      ['when', 'string', true, '@slot'],
      ['people', 'integer', false, ''],
      ['plan', 'choice', true, ''],
    ]);
  });

  it('checks each argument in its own type', () => {
    const f = flowBlank.func('book_it', { mode: 'tool', tool: 'book', arguments: [{ name: 'when', kind: 'string', expr: '@slot', choices: [] }, { name: 'people', kind: 'integer', expr: '@slot * 2', choices: [] }, { name: 'plan', kind: 'choice', expr: 'gold', choices: ['basic', 'pro'] }] });
    const t = texts(through(f, [v('slot')]), tools);
    expect(t).toContain("Book it, argument people: @slot isn't a number");
    expect(t).toContain('Book it, argument plan must be one of basic, pro');
  });

  it('says when the tool’s arguments changed', () => {
    const f = flowBlank.func('book_it', { mode: 'tool', tool: 'book', arguments: [{ name: 'when', kind: 'string', expr: 'now', choices: [] }] });
    expect(texts(through(f), tools)).toContain("Book it: book's arguments changed. Open it to fill them in again");
  });

  it('wants a calculation to save in a number', () => {
    const f = flowBlank.func('add_up', { mode: 'calc', calc: '@a + 1', writes: 'total' });
    expect(texts(through(f, [v('a', 'number'), v('total')]))).toContain('Add up: a calculation saves in a number variable');
  });

  it('wires a step’s off-topic function and fail node as links, and follows renames and removals', () => {
    const d = through(flowBlank.func('note_it', { template: 'Hi @who', writes: 'note' }), [v('who'), v('note')]);
    d.nodes.push(flowBlank.node('ask', { instruction: 'Ask', next: '' }));
    const ack = d.nodes[0];
    ack.off_topic_to = 'note_it';
    ack.on_fail = 'ask';
    const links = flowLinks(d);
    expect(links.some((l) => l.key === 'offtopic' && l.to === 'note_it')).toBe(true);
    expect(links.some((l) => l.key === 'fail' && l.to === 'ask')).toBe(true);
    flowRename(d, 'note_it', 'jot');
    expect(ack.off_topic_to).toBe('jot');
    flowRemove(d, new Set(['jot']));
    expect(ack.off_topic_to).toBe('');
  });
});

/** The form under test, with a flow it changes. */
function Harness({ start, kind }: { start: FlowDef; kind: 'ai' | 'func' }) {
  const [def, setDef] = useState(start);
  const ctx: FormCtx = {
    def,
    locked: false,
    tools: [],
    change: (fn) =>
      setDef((d: FlowDef) => {
        const c = clone(d);
        fn(c);
        return c;
      }),
    select: () => {},
    close: () => {},
    models: { llm: { id: 'x', name: 'Writer', inputs: new Set(['text']), known: true, box: false }, judge: { id: 'j', name: 'Jev', inputs: new Set(['text', 'image']), known: true, box: true } },
  };
  const Form = kind === 'ai' ? AiForm : FuncForm;
  const s = kind === 'ai' ? def.ais[0] : def.funcs[0];
  return (
    <>
      <Form s={s} ctx={ctx} remove={() => {}} />
      <output data-testid="def">{JSON.stringify(def)}</output>
    </>
  );
}
const current = () => JSON.parse(screen.getByTestId('def').textContent || '{}');

describe('the AI call form', () => {
  it('switches to System 1 with one question, and adds a variable for its answer', () => {
    render(<Harness kind="ai" start={through(flowBlank.ai('judge_it'))} />);
    fireEvent.click(screen.getByRole('radio', { name: /System 1/ }));
    expect(current().ais[0]).toMatchObject({ engine: 'system1', questions: [{ kind: 'choice' }] });
    expect(screen.getByText('Jev')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Saves the answer in/ }));
    fireEvent.click(screen.getByRole('button', { name: /New variable/ }));
    const d = current();
    expect(d.ais[0].questions[0].writes).toBe('answer');
    expect(d.variables.find((x: any) => x.name === 'answer')).toMatchObject({ kind: 'label' });
  });

  it('warns when the prompt names media the model can’t take', () => {
    render(<Harness kind="ai" start={through(flowBlank.ai('look', { prompt: 'See @camera_now' }))} />);
    expect(screen.getByRole('alert')).toHaveTextContent("Writer can't take pictures");
  });
});

describe('the Function step form', () => {
  it('turns a text function into a calculation that saves in a number', () => {
    render(<Harness kind="func" start={through(flowBlank.func('work_out'), [v('total', 'number')])} />);
    fireEvent.click(screen.getByRole('button', { name: /What it does/ }));
    fireEvent.click(screen.getByRole('option', { name: /Calculate/ }));
    expect(current().funcs[0].mode).toBe('calc');
    fireEvent.click(screen.getByRole('button', { name: /Saves the result in/ }));
    fireEvent.click(screen.getByRole('option', { name: /total/ }));
    expect(current().funcs[0].writes).toBe('total');
  });
});
