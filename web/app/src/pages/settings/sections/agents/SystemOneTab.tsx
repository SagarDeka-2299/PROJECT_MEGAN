// An agent's System 1 tab: for each thing System 1 is asked, the model asked
// it (with fallbacks), the state VESPER sends, the question and what each
// answer means (classic judgeForm, on the open agent's judge_prompts).

import { Lightning, ListBullets } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Card, CardBody, Input, Segmented } from '../../../../components/ui';
import { PromptBox } from '../../../../features/flows/PromptBox';
import { useSettings } from '../../draft';
import { CardHeader, Disclosure, StringList } from '../../parts';
import type { Agent, AgentTask } from './model';
import { Rules } from './Rules';
import { AgentReset, agentVars, editAgent } from './shared';

type S1Id = 'turn' | 'answer' | 'resume' | 'sound';

/** What the call-time names in System 1's prompts stand for. */
const S1_VARS: Record<string, string> = {
  context: 'The call so far',
  said: 'The user’s words up to the pause',
  earlier: 'What the user said just before, over VESPER',
  question: 'What the saved answer was prepared for',
  answer: 'The saved answer',
  heard: 'The part of the answer already spoken',
  unspoken: 'The part not yet spoken',
  fillers: 'The user’s fillers, one a line',
  item: 'The phrase',
  index: 'Its place, from 1',
};

/** A question's answers: a fixed word and the field saying what it means. */
type Answer = [string, string];
/** One question: its name, its field, an answer per phrase of a list (`each`), and fixed answers. */
interface Question {
  id: string;
  field: string;
  each?: { list: string; title: string; field: string };
  answers: Answer[];
}
interface S1Task {
  id: S1Id;
  rule: AgentTask;
  title: string;
  when: string;
  state: [string, string[]];
  questions: (judge: any) => Question[];
}

const S1_TASKS: S1Task[] = [
  {
    id: 'turn',
    rule: 's1_turn',
    title: 'At each pause',
    when: 'Is the user done, and what may VESPER say meanwhile? (one call)',
    state: ['turn_state', ['context', 'said', 'earlier']],
    questions: (j) => [
      { id: 'complete', field: 'complete', answers: [['yes', 'complete_yes'], ['no', 'complete_no']] },
      ...(j.fillers?.length ? [{ id: 'filler', field: 'filler', each: { list: 'fillers', title: 'VESPER’s backchannels', field: 'filler_option' }, answers: [['none', 'filler_none']] as Answer[] }] : []),
      ...(j.repairs?.length ? [{ id: 'repair', field: 'repair', each: { list: 'repairs', title: 'VESPER’s repairs', field: 'repair_option' }, answers: [['pass', 'repair_pass']] as Answer[] }] : []),
      ...(j.nudges?.length ? [{ id: 'nudge', field: 'nudge', each: { list: 'nudges', title: 'VESPER’s nudges', field: 'nudge_option' }, answers: [] }] : []),
    ],
  },
  {
    id: 'answer',
    rule: 's1_answer',
    title: 'A saved answer',
    when: 'May an answer prepared earlier be spoken as it is?',
    state: ['answer_state', ['context', 'said', 'question', 'answer']],
    questions: () => [{ id: 'use', field: 'answer_check', answers: [['yes', 'answer_check_yes'], ['no', 'answer_check_no']] }],
  },
  {
    id: 'resume',
    rule: 's1_resume',
    title: 'Paused mid-answer',
    when: 'A sound stopped VESPER: what did the user say?',
    state: ['resume_state', ['context', 'heard', 'unspoken', 'said']],
    questions: () => [{ id: 'said', field: 'resume', each: { list: 'fillers', title: 'the user’s fillers', field: 'resume_option' }, answers: [['new', 'resume_new'], ['continue', 'resume_continue'], ['answer', 'resume_answer']] }],
  },
  {
    id: 'sound',
    rule: 's1_sound',
    title: 'A sound over VESPER',
    when: 'Was it one of your fillers? It hears the sound, and reads your fillers as text.',
    state: ['sound_state', ['fillers']],
    questions: () => [{ id: 'sound', field: 'sound', each: { list: 'recordings', title: 'your recorded fillers', field: 'sound_option' }, answers: [['none', 'sound_none']] }],
  },
];

/** System 1's models and prompts for agent `i`. */
export function SystemOneTab({ i, a }: { i: number; a: Agent }) {
  const { cfg } = useSettings();
  const [id, setId] = useState<S1Id>('turn');
  const task = S1_TASKS.find((t) => t.id === id) ?? S1_TASKS[0];
  const [stateField, stateVars] = task.state;
  return (
    <div className="grid gap-4">
      <div className="max-w-full overflow-x-auto">
        <Segmented label="System 1 task" value={id} onChange={setId} options={S1_TASKS.map((t) => ({ value: t.id, label: t.title, hint: t.when }))} />
      </div>
      <Rules i={i} a={a} task={task.rule} icon={<Lightning size={16} />} title="Model" about={id === 'sound' ? 'Hears the sound and reads your fillers as text, then the ones tried when it fails.' : 'The System 1 model asked this, then the ones tried when it fails.'} />
      <Card>
        <CardHeader icon={<Lightning size={16} />} title={task.title} subtitle={task.when} />
        <CardBody className="grid gap-4">
          <Prompt i={i} a={a} field={stateField} label="The state VESPER sends" rows={5} vars={stateVars} tag="state" />
          {task.questions(cfg.judge ?? {}).map((q) => (
            <QuestionForm key={q.field} i={i} a={a} q={q} />
          ))}
        </CardBody>
      </Card>
    </div>
  );
}

function QuestionForm({ i, a, q }: { i: number; a: Agent; q: Question }) {
  return (
    <section className="grid gap-3 rounded-xl border border-hairline p-3" aria-label={`The ${q.id} question`}>
      <Prompt i={i} a={a} field={q.field} label={`The ${q.id} question`} rows={3} tag="choice" />
      <p className="flex items-center gap-1.5 text-xs font-medium text-muted">
        <ListBullets size={14} aria-hidden />
        Answers
      </p>
      <div className="grid gap-3 sm:pl-3">
        {q.each && (
          <div className="grid gap-1.5">
            <Prompt i={i} a={a} field={q.each.field} label={`What each of ${q.each.title} means`} rows={2} vars={['item', 'index']} tag="for each" mustUse="item" />
            <p className="text-xs text-muted">One answer per phrase, named by its place (@index). Edit the phrases in Settings → Voices.</p>
            <Guide i={i} a={a} field={q.each.field} />
          </div>
        )}
        {q.answers.map(([word, field]) => (
          <div key={field} className="grid gap-1.5">
            <Prompt i={i} a={a} field={field} label={`What ${word} means`} rows={2} tag={word} />
            <Guide i={i} a={a} field={field} />
          </div>
        ))}
      </div>
    </section>
  );
}

/** One of System 1's prompts, with its reset. `mustUse`: a name the text has to contain. */
function Prompt({ i, a, field, label, rows, vars = [], tag, mustUse }: { i: number; a: Agent; field: string; label: string; rows: number; vars?: string[]; tag: string; mustUse?: string }) {
  const { base } = useSettings();
  const { items, known } = agentVars(
    base,
    a,
    vars.map((v) => [v, S1_VARS[v] ?? 'Filled during the call']),
  );
  const value: string = a.judge_prompts?.[field] ?? '';
  const missing = mustUse && !new RegExp(`@${mustUse}(?![A-Za-z0-9_])`).test(value) ? `It must use @${mustUse}.` : null;
  return (
    <div className="grid gap-1">
      <div className="flex items-center gap-1.5">
        <Badge tone="accent">{tag}</Badge>
        <AgentReset i={i} rel={`judge_prompts.${field}`} />
      </div>
      <PromptBox label={label} rows={rows} value={value} onChange={(v) => editAgent(i, (x) => ((x.judge_prompts ??= {})[field] = v))} items={items} known={known} error={missing} />
    </div>
  );
}

/** An answer's optional guidance: what it doesn't cover, and examples. */
function Guide({ i, a, field }: { i: number; a: Agent; field: string }) {
  const g = a.judge_prompts?.guides?.[field] ?? { not: '', examples: [] };
  const set = (k: 'not' | 'examples', v: unknown) =>
    editAgent(i, (x) => {
      const all = ((x.judge_prompts ??= {}).guides ??= {});
      const next = { not: '', examples: [], ...all[field], [k]: v };
      if (!next.not && !next.examples.length) delete all[field];
      else all[field] = next;
    });
  return (
    <Disclosure title="More guidance" defaultOpen={!!g.not || g.examples.length > 0}>
      <label className="grid gap-1">
        <span className="text-[13px] font-medium text-ink-2">Doesn’t cover</span>
        <Input value={g.not} placeholder="Optional" onChange={(e) => set('not', e.target.value)} />
      </label>
      <StringList label="Examples" items={g.examples} onChange={(v) => set('examples', v)} placeholder="Add an example" max={200} />
    </Disclosure>
  );
}
