// AI calls (the LLM, or System 1's typed questions), Function steps, and what
// they share with steps and jobs: tool arguments, off-topic and failure
// handlers, a variable to save in (classic FlowAiBody, FlowSystem1, FlowEach,
// FlowFuncBody, FlowFuncForm, FlowToolArgs, FlowVarPick, FlowOffTopicField,
// FlowSure, FlowChips, FlowModelInfo).

import { ArrowUp, ArrowsClockwise, BracketsCurly, Brain, Calculator, Camera, Copy, FrameCorners, Lightning, ListBullets, ListChecks, Microphone, Plus, Ranking, SlidersHorizontal, TextAa, ThumbsUp, Trash, TreeStructure, VideoCamera, Wrench, X } from '@phosphor-icons/react';
import { useState, type ReactNode } from 'react';
import { Button, IconButton, Input, Switch, cn } from '../../components/ui';
import { Glyph } from './icons';
import { Caps, FField, FlowPrompt, NameField, Note, NumberBox, Panel, Seg, deleteBtn, elementPanel, toolOptions, type ElementFormProps, type FormCtx } from './forms';
import {
  FLOW_ARG_KINDS,
  FLOW_ASKS,
  FLOW_FUNC_MODES,
  FLOW_JOBS,
  FLOW_MEDIA,
  FLOW_REQUIRED,
  FLOW_TYPES,
  clone,
  flowAll,
  flowArgsStored,
  flowBlank,
  flowBlankVar,
  flowColor,
  flowEachName,
  flowEachProblem,
  flowHasRoom,
  flowJobKind,
  flowJobLook,
  flowJobTitle,
  flowMediaOff,
  flowNewSchema,
  flowOffTopic,
  flowSetOffTopic,
  flowState,
  flowTakes,
  flowTitle,
  flowToolArgs,
  flowUniqueName,
  type FlowDef,
} from './model';
import { Pick, type PickOption } from './Pick';
import { MODALITY, type StepModel } from './stepModel';

type Set1 = (fn: (x: any) => void) => void;

const TEXT_ONLY: StepModel = { id: '', name: 'No model', inputs: new Set(['text']), known: false, box: false };
const MEDIA_ICON: Record<string, ReactNode> = { text: <TextAa size={13} />, image: <Camera size={13} />, audio: <Microphone size={13} />, video: <VideoCamera size={13} /> };
const ASK_ICON: Record<string, ReactNode> = { yes_no: <ThumbsUp size={14} />, choice: <ListBullets size={14} />, many: <ListChecks size={14} />, score: <Ranking size={14} />, box: <FrameCorners size={14} /> };
const FUNC_ICON: Record<string, ReactNode> = { tool: <Wrench size={14} />, text: <TextAa size={14} />, calc: <Calculator size={14} /> };

/** A field with a label above a picker (a `<label>` would swallow the menu's clicks). */
function Field({ label, help, children }: { label: string; help?: ReactNode; children: ReactNode }) {
  return (
    <div className="grid min-w-0 gap-1.5">
      <span className="text-[13px] font-medium text-ink-2">{label}</span>
      {children}
      {help && <small className="text-xs text-muted">{help}</small>}
    </div>
  );
}

/** A new Function step beside `from`, set as its handler `field` (off topic or failure). */
function newFunction(ctx: FormCtx, from: string, field: string) {
  ctx.change((d) => {
    const src = flowState(from, d);
    const name = flowUniqueName('function', d);
    const [x, y] = src.position || [0, 0];
    d.funcs = d.funcs || [];
    d.funcs.push(flowBlank.func(name, { position: [x + 120, y + 240] }));
    src[field] = name;
  });
}

/** Where it goes if it fails: the default (Call failed), or any step. A jump, not a link. */
export function FailPick({ label, help, value, self, ctx, onChange }: { label: string; help?: string; value: string; self: string; ctx: FormCtx; onChange: (v: string) => void }) {
  const options: PickOption[] = [
    { value: '', label: 'Default handler', note: 'Call failed', color: FLOW_REQUIRED.on_failure.color, about: 'The call ends with the Call failed goodbye' },
    ...flowAll(ctx.def)
      .filter((x) => flowTakes(x) && x.name !== self && x.name !== 'on_failure')
      .map((x) => ({ value: x.name, label: flowTitle(x.name), color: flowColor(x) })),
  ];
  return (
    <Field label={label} help={help}>
      <Pick label={label} value={value === 'on_failure' ? '' : value} options={options} onChange={onChange} action={ctx.locked ? undefined : { label: 'New Function step', run: () => newFunction(ctx, self, field(ctx.def, self)) }} />
    </Field>
  );
}
const field = (def: FlowDef, name: string) => ('on_error' in (flowState(name, def) || {}) ? 'on_error' : 'on_fail');

/** How a step or job handles off topic: the default, its own instruction, or a Function step. */
export function OffTopicField({ s, set, ctx }: { s: any; set: Set1; ctx: FormCtx }) {
  const v = flowOffTopic(s);
  const options: PickOption[] = [
    { value: 'default', label: 'Default handler', note: 'Off topic', color: FLOW_REQUIRED.off_topic.color, about: 'The flow’s Off topic default answers it, then comes back' },
    { value: 'own', label: 'Its own instruction', color: FLOW_REQUIRED.off_topic.color, about: 'Says what to do off topic, right here' },
    ...(ctx.def.funcs || []).map((f: any) => ({ value: `fn:${f.name}`, label: flowTitle(f.name), icon: <Glyph name="function" size={14} />, about: 'Runs this function, then comes back' })),
  ];
  return (
    <>
      <Field label="Off topic" help={`${options.find((o) => o.value === v)?.about || ''}.`}>
        <Pick label="Off topic" value={v} options={options} onChange={(x) => set((y) => flowSetOffTopic(y, x))} action={s.name && !ctx.locked ? { label: 'New Function step', run: () => newFunction(ctx, s.name, 'off_topic_to') } : undefined} />
      </Field>
      {v === 'own' && <FlowPrompt label="What to do off topic" rows={2} value={s.off_topic || ''} placeholder="Answer in a few words, then come back to this step." def={ctx.def} onChange={(x) => set((y) => (y.off_topic = x))} />}
    </>
  );
}

/** A variable to save in: the chosen one shows; the rest, and a new one, in its menu. */
export function VarPick({ label, help, value, ctx, kinds, match, make, optional, onChange }: { label: string; help?: string; value: string; ctx: FormCtx; kinds?: string[] | null; match?: ((v: any) => boolean) | null; make?: any; optional?: boolean; onChange: (v: string) => void }) {
  const def = ctx.def;
  const fits = def.variables.filter((x: any) => x.name && (((!kinds || kinds.includes(x.kind)) && (!match || match(x))) || x.name === value));
  const create = () => {
    const base =
      String(make?.name || 'answer')
        .toLowerCase()
        .replace(/[^a-z0-9_]+/g, '_')
        .replace(/^_|_$/g, '') || 'answer';
    let name = base;
    let i = 2;
    while (def.variables.some((x: any) => x.name === name)) name = `${base}_${i++}`;
    ctx.change((d) => d.variables.push({ ...flowBlankVar(), description: make?.description || 'An answer', ...make, name }));
    onChange(name);
  };
  const options: PickOption[] = [...(optional ? [{ value: '', label: 'Nowhere' }] : []), ...fits.map((x: any) => ({ value: x.name, label: x.name, color: FLOW_TYPES[x.kind]?.color, note: FLOW_TYPES[x.kind]?.label, title: x.description }))];
  return (
    <Field label={label} help={help}>
      <Pick label={label} value={value || ''} options={options} placeholder={optional ? 'Nowhere' : 'Choose a variable'} onChange={onChange} action={make && !ctx.locked ? { label: `New variable · ${make.schema || FLOW_TYPES[make.kind]?.label}`, run: create } : undefined} />
    </Field>
  );
}

/** A slider for a level of sureness, in percent; at `off` or below it is off. */
export function Sure({ label, help, value, off = 0, min = 0, max = 95, onChange }: { label: string; help?: string; value: number; off?: number; min?: number; max?: number; onChange: (v: number) => void }) {
  const pct = Math.round((value || 0) * 100);
  return (
    <label className="grid gap-1.5 text-[13px] font-medium text-ink-2">
      <span className="flex justify-between">
        {label}
        <b className="font-semibold tabular text-ink">{pct <= off ? 'Off' : `${pct}%`}</b>
      </span>
      <input type="range" min={min} max={max} step={5} value={pct} aria-label={label} onChange={(e) => onChange(+e.target.value / 100)} className="w-full accent-[var(--accent)]" />
      {help && <small className="text-xs font-normal text-muted">{help}</small>}
    </label>
  );
}

/** Examples as chips, each removable, and a box to add one (kept one a line). */
export function Chips({ value, onChange, label }: { value: string | undefined; onChange: (v: string) => void; label: string }) {
  const [draft, setDraft] = useState('');
  const items = (value || '')
    .split('\n')
    .map((x) => x.trim())
    .filter(Boolean);
  const add = () => {
    const t = draft.trim();
    if (!t) return;
    onChange([...items, t].join('\n'));
    setDraft('');
  };
  return (
    <div className="grid gap-1.5">
      {items.length > 0 && (
        <div className="flex flex-wrap gap-1">
          {items.map((x, k) => (
            <span key={k} className="inline-flex max-w-full items-center gap-1 rounded-full bg-surface-2 py-0.5 pl-2.5 pr-1 text-xs text-ink-2">
              <span className="truncate">{x}</span>
              <button type="button" aria-label={`Remove ${x}`} onClick={() => onChange(items.filter((_, i) => i !== k).join('\n'))} className="grid size-4 place-items-center rounded-full hover:bg-surface-3">
                <X size={10} />
              </button>
            </span>
          ))}
        </div>
      )}
      <div className="flex gap-1.5">
        <Input
          value={draft}
          placeholder="Add an example"
          aria-label={label}
          className="h-8 min-w-0 flex-1"
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              add();
            }
          }}
        />
        <Button size="sm" icon={<Plus size={12} />} disabled={!draft.trim()} onClick={add}>
          Add
        </Button>
      </div>
    </div>
  );
}

/** The model a step runs on and what it takes, as chips. */
export function ModelInfo({ model, what }: { model: StepModel; what: string }) {
  return (
    <div className="grid gap-2 rounded-xl border border-hairline p-2.5">
      <div className="flex min-w-0 items-baseline gap-2 text-[13px]">
        <span className="shrink-0 text-muted">{`${what} model`}</span>
        <b className="min-w-0 flex-1 truncate font-semibold text-ink" title={model.id}>
          {model.name}
        </b>
        <a href="#settings/models" className="shrink-0 text-xs font-medium text-accent hover:underline">
          Change
        </a>
      </div>
      <div className="flex flex-wrap gap-1" aria-label="What it takes">
        {Object.entries(MODALITY).map(([k, label]) => {
          const on = model.inputs.has(k) || (!model.known && k === 'text');
          return (
            <span key={k} title={on ? `It takes ${label.toLowerCase()}` : `It can't take ${label.toLowerCase()}`} className={cn('inline-flex h-6 items-center gap-1 rounded-full px-2 text-xs', on ? 'bg-accent-soft text-ink' : 'bg-surface-2 text-muted-soft line-through')}>
              {MEDIA_ICON[k]}
              {label}
            </span>
          );
        })}
      </div>
      {!model.known && <small className="text-xs text-muted">Not on OpenRouter’s list, so only text is offered here.</small>}
    </div>
  );
}

/** A tool's arguments, from its schema: each worked out from variables, in its own type. */
export function ToolArgs({ s, set, ctx }: { s: any; set: Set1; ctx: FormCtx }) {
  if (!s.tool) return null;
  const rows = flowToolArgs(ctx.tools, s.tool, s.arguments || []);
  const save = (name: string, expr: string) =>
    set((x) => {
      x.arguments = flowArgsStored(flowToolArgs(ctx.tools, x.tool, x.arguments || [])).map((a) => (a.name === name ? { ...a, expr } : a));
      x.args = '';
    });
  if (!rows.length) return <small className="text-xs text-muted">{`${s.tool} takes no arguments.`}</small>;
  const def = ctx.def;
  return (
    <div className="grid gap-1.5">
      <span className="text-[13px] font-medium text-ink-2">Arguments</span>
      <div className="grid gap-2">
        {rows.map((a) => {
          const k = FLOW_ARG_KINDS[a.kind];
          const labels = def.variables.filter((v: any) => v.kind === 'label' && v.labels.length && v.labels.every((l: string) => a.choices.includes(l)));
          return (
            <div key={a.name} className="grid gap-1.5 rounded-xl border border-hairline p-2.5">
              <div className="flex min-w-0 items-center gap-2">
                <b className="min-w-0 flex-1 truncate font-mono text-[13px] font-medium text-ink">
                  {a.name}
                  {!a.required && <span className="font-sans font-normal text-muted"> (optional)</span>}
                </b>
                <span className="rounded-full px-2 py-0.5 text-[11px] font-medium" style={{ color: k.color, background: `color-mix(in srgb, ${k.color} 14%, var(--surface))` }}>
                  {k.label}
                </span>
              </div>
              {a.about && <small className="text-xs text-muted">{a.about}</small>}
              {a.kind === 'choice' ? (
                <Pick label={a.name} value={a.expr} placeholder="Choose a value" onChange={(v) => save(a.name, v)} options={[...a.choices.map((c) => ({ value: c, label: c })), ...labels.map((v: any) => ({ value: `@${v.name}`, label: `@${v.name}`, color: FLOW_TYPES.label.color, note: 'variable' }))]} />
              ) : (
                <FlowPrompt
                  label={<span className="sr-only">{`${a.name} value`}</span>}
                  kind={a.kind === 'number' || a.kind === 'integer' ? 'calc' : a.kind === 'boolean' ? 'cond' : undefined}
                  rows={a.kind === 'json' ? 2 : 1}
                  value={a.expr}
                  placeholder={a.kind === 'string' ? '@first_name' : a.kind === 'boolean' ? '@team_size > 50' : a.kind === 'json' ? '["@city"]' : '@team_size * 2'}
                  def={def}
                  onChange={(v) => save(a.name, v)}
                />
              )}
              <small className="text-xs text-muted">{k.help}</small>
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** Pick a tool: its arguments are filled in afresh from its schema. */
function ToolPick({ s, set, ctx }: { s: any; set: Set1; ctx: FormCtx }) {
  const on = ctx.tools.filter((t) => t.enabled && t.name);
  return (
    <Field label="Tool" help={!on.length ? 'Add a tool first, in Settings → Tools.' : undefined}>
      <Pick
        label="Tool"
        value={s.tool}
        placeholder="Choose a tool"
        options={toolOptions(ctx.tools, s.tool).map((o) => ({ value: o.value, label: o.value, icon: <Wrench size={14} />, about: ctx.tools.find((t) => t.name === o.value)?.description || o.title }))}
        onChange={(v) =>
          set((x) => {
            x.tool = v;
            x.args = '';
            x.arguments = flowArgsStored(flowToolArgs(ctx.tools, v));
          })
        }
      />
    </Field>
  );
}

// ── Function steps ──

/** What a Function step does: call a tool, fill in text, or calculate. */
export function FuncBody({ s, set, ctx }: { s: any; set: Set1; ctx: FormCtx }) {
  const mode = s.mode || 'text';
  const def = ctx.def;
  const first = ctx.tools.find((t) => t.enabled && t.name)?.name || '';
  return (
    <>
      <Field label="Does">
        <Pick
          label="What it does"
          value={mode}
          onChange={(m) =>
            set((x) => {
              x.mode = m;
              x.writes = '';
              if (m === 'tool' && !x.tool) {
                x.tool = first;
                x.args = '';
                x.arguments = flowArgsStored(flowToolArgs(ctx.tools, first));
              }
            })
          }
          options={Object.entries(FLOW_FUNC_MODES).map(([k, m]) => ({ value: k, label: m.label, about: m.about, icon: FUNC_ICON[k] }))}
        />
      </Field>
      {mode === 'tool' && (
        <>
          <ToolPick s={s} set={set} ctx={ctx} />
          <ToolArgs s={s} set={set} ctx={ctx} />
          <VarPick label="Saves its result in" help="Optional." optional value={s.writes} ctx={ctx} make={{ kind: 'string', name: s.tool || 'result', description: `What ${s.tool || 'the tool'} returns` }} onChange={(v) => set((x) => (x.writes = v))} />
        </>
      )}
      {mode === 'text' && (
        <>
          <FlowPrompt label="Text" help="With @variables filled in." rows={3} value={s.template || ''} placeholder="@benefit. @rollout." def={def} onChange={(v) => set((x) => (x.template = v))} />
          <VarPick label="Saves it in" value={s.writes} ctx={ctx} make={{ kind: 'string', name: s.name || 'text', description: 'Filled-in text' }} onChange={(v) => set((x) => (x.writes = v))} />
        </>
      )}
      {mode === 'calc' && (
        <>
          <FlowPrompt kind="calc" label="Calculation" help="Number variables, numbers, + - * / and brackets." rows={2} value={s.calc || ''} placeholder="(@price + @tax) * @quantity" def={def} onChange={(v) => set((x) => (x.calc = v))} />
          <VarPick label="Saves the result in" value={s.writes} ctx={ctx} kinds={['number']} make={{ kind: 'number', name: s.name || 'result', description: 'A worked-out number' }} onChange={(v) => set((x) => (x.writes = v))} />
        </>
      )}
    </>
  );
}

/** A Function step: a tool called by hand, or text and numbers worked out from variables. */
export function FuncForm({ s, ctx, remove }: ElementFormProps) {
  const set: Set1 = (fn) => ctx.change((d) => fn(flowState(s.name, d)));
  const detour = flowAll(ctx.def)
    .filter((x) => x.off_topic_to === s.name)
    .map((x) => flowTitle(x.name));
  return elementPanel(
    s,
    ctx,
    deleteBtn(ctx, () => remove(s.name)),
    <>
      <Note icon={<Glyph name="function" size={14} weight="regular" />}>{detour.length ? `Runs when the caller goes off topic at ${detour.join(', ')}, then the call goes back.` : 'Runs in silence, then goes on.'}</Note>
      <NameField s={s} ctx={ctx} />
      <FuncBody s={s} set={set} ctx={ctx} />
      <NumberBox label="Longest wait, in seconds" help="0 means 10 seconds." value={Math.round((s.timeout_ms || 0) / 1000)} onChange={(v) => set((x) => (x.timeout_ms = v * 1000))} />
      <GoesPick label="Then goes to" help={detour.length ? 'Optional when it only handles off topic.' : undefined} value={s.next} self={s.name} ctx={ctx} onChange={(v) => set((x) => (x.next = v))} />
      <small className="text-xs text-muted">If it fails, its result stays empty and the call goes on: its failures are its own.</small>
    </>,
  );
}

/** Where it goes next, as one capsule with the other steps in its menu. */
function GoesPick({ label, help, value, self, ctx, onChange }: { label: string; help?: string; value: string; self: string; ctx: FormCtx; onChange: (v: string) => void }) {
  const def = ctx.def;
  const options = flowAll(def)
    .filter((x) => flowTakes(x) && x.name !== self && (x.name === value || flowHasRoom(x, def)))
    .map((x) => ({ value: x.name, label: flowTitle(x.name), color: flowColor(x) }));
  return (
    <Field label={label} help={help}>
      <Pick label={label} value={value || ''} options={options} placeholder="Choose a step" onChange={onChange} />
    </Field>
  );
}

// ── AI calls ──

/** What an AI call asks, and where its answer goes: the AI step's and an AI job's alike. */
export function AiBody({ s, set, ctx, name }: { s: any; set: Set1; ctx: FormCtx; name: string }) {
  const sys1 = s.engine === 'system1';
  const model = (sys1 ? ctx.models?.judge : ctx.models?.llm) || TEXT_ONLY;
  const def = ctx.def;
  const off = flowMediaOff(sys1 ? [s.state, ...(s.questions || []).map((q: any) => q.question)].join(' ') : s.prompt, model.inputs);
  const schema = (def.schemas || []).find((x: any) => x.name === s.schema);
  const newSchema = () => {
    let made = '';
    ctx.change((d) => {
      made = flowNewSchema(d);
    });
    set((x) => {
      x.schema = made;
      x.writes = '';
    });
    ctx.pane?.('schemas');
  };
  const engine = (e: string) =>
    set((x) => {
      x.engine = e;
      x.state ??= '';
      x.questions ??= [];
      if (e === 'system1' && !x.questions.length) {
        x.questions = [flowBlank.question()];
        x.tool = '';
        x.structured = false;
      }
    });
  return (
    <>
      <Seg
        label="Who answers"
        value={sys1 ? 'system1' : 'llm'}
        onChange={(v) => engine(v === 'system1' ? 'system1' : '')}
        options={[
          { value: 'llm', label: 'LLM', icon: <Brain size={14} /> },
          { value: 'system1', label: 'System 1', icon: <Lightning size={14} /> },
        ]}
      />
      <ModelInfo model={model} what={sys1 ? 'System 1' : 'LLM'} />
      {off.length > 0 && (
        <p role="alert" className="text-xs text-error">
          {`${model.name} can't take ${[...new Set(off.map((m) => MODALITY[m.input].toLowerCase()))].join(' or ')}: remove ${off.map((m) => '@' + m.name).join(', ')}, or pick a model that can.`}
        </p>
      )}
      {sys1 ? (
        <System1 s={s} set={set} ctx={ctx} model={model} />
      ) : (
        <>
          <FlowPrompt label="Prompt" help={model.inputs.size > 1 ? 'Sent to the AI model, with @variables and the media it can take.' : 'Sent to the AI model, with @variables.'} media={model.inputs} rows={4} value={s.prompt || ''} placeholder="Join these into one friendly spoken sentence: @draft" def={def} onChange={(v) => set((x) => (x.prompt = v))} />
          <Field label="Answers">
            <Pick
              label="How it answers"
              value={s.structured ? 'structured' : 'words'}
              onChange={(v) =>
                set((x) => {
                  x.structured = v === 'structured';
                  x.writes = '';
                  if (x.structured) x.tool = '';
                  else x.schema = '';
                })
              }
              options={[
                { value: 'words', label: 'In words', icon: <TextAa size={14} />, about: 'Free text, saved as it comes.' },
                { value: 'structured', label: 'Structured', icon: <BracketsCurly size={14} />, about: 'JSON in the exact shape of a schema.' },
              ]}
            />
          </Field>
          {s.structured && (
            <Field label="Schema" help={schema ? `It answers with ${schema.fields.map((f: any) => f.name).filter(Boolean).join(', ') || 'no fields yet'}. Change its fields under Schemas.` : 'The exact shape of the answer: make one, or pick one from Schemas.'}>
              <Pick
                label="Schema"
                value={s.schema || ''}
                placeholder="Choose a schema"
                onChange={(v) =>
                  set((x) => {
                    x.schema = v;
                    x.writes = '';
                  })
                }
                action={ctx.locked ? undefined : { label: 'New schema', run: newSchema }}
                options={(def.schemas || [])
                  .filter((x: any) => x.name)
                  .map((x: any) => ({ value: x.name, label: x.name, icon: <TreeStructure size={14} />, about: x.fields.map((f: any) => `${f.name || '?'}: ${FLOW_TYPES[f.kind]?.label.toLowerCase()}`).join(', ') || 'No fields yet' }))}
              />
            </Field>
          )}
          {!s.structured && <Caps label="Tool" help="Optional. The model must call it before it answers." clearable value={s.tool || ''} onChange={(v) => set((x) => (x.tool = v))} options={toolOptions(ctx.tools, s.tool || '')} />}
          {(!s.structured || s.schema) && (
            <VarPick
              label="Saves its answer in"
              value={s.writes}
              ctx={ctx}
              kinds={s.structured ? ['custom'] : null}
              match={s.structured ? (x) => x.schema === s.schema : null}
              help={s.structured ? `A variable of schema ${s.schema}.` : undefined}
              make={s.structured ? { kind: 'custom', schema: s.schema, name: name || s.schema, description: `What ${flowTitle(name || 'the AI call')} answers` } : { kind: 'string', name: name || 'answer', description: `What ${flowTitle(name || 'the AI call')} answers` }}
              onChange={(v) => set((x) => (x.writes = v))}
            />
          )}
        </>
      )}
    </>
  );
}

/** System 1: what it looks at, and the typed questions it answers about it. */
export function System1({ s, set, ctx, model }: { s: any; set: Set1; ctx: FormCtx; model: StepModel }) {
  const qs: any[] = s.questions || [];
  const def = ctx.def;
  const q = (i: number, fn: (x: any) => void) => set((x) => fn(x.questions[i]));
  const pictured = FLOW_MEDIA.some((m) => m.input === 'image' && new RegExp(`@${m.name}(?![A-Za-z0-9_])`).test(s.state || ''));
  const takes = [...model.inputs].map((k) => MODALITY[k]?.toLowerCase()).filter(Boolean);
  return (
    <>
      <FlowPrompt
        label="Looks at"
        help={`The words, @variables and media it judges. ${model.name} takes ${takes.join(', ')}.`}
        media={model.inputs}
        rows={3}
        value={s.state || ''}
        placeholder={model.inputs.has('image') ? 'What the caller wants: @first_name … Camera: @camera_now' : 'What the caller wants: @first_name …'}
        def={def}
        onChange={(v) => set((x) => (x.state = v))}
      />
      <div className="grid gap-2">
        <span className="text-[13px] font-medium text-ink-2">Questions</span>
        {qs.map((x, i) => (
          <section key={i} aria-label={`Question ${i + 1}`} className="grid gap-3 rounded-xl border border-hairline p-2.5">
            <div className="flex min-w-0 items-center gap-1.5">
              <span className="grid size-6 shrink-0 place-items-center rounded-full bg-accent-soft text-accent">{ASK_ICON[x.kind]}</span>
              <b className="text-[13px] font-semibold text-ink">{`Question ${i + 1}`}</b>
              <small className="min-w-0 flex-1 truncate text-xs text-muted">{FLOW_ASKS[x.kind]?.label}</small>
              {i > 0 && <IconButton size="sm" label="Move up" icon={<ArrowUp size={14} />} onClick={() => set((y) => y.questions.splice(i - 1, 0, ...y.questions.splice(i, 1)))} />}
              <IconButton size="sm" label={`Copy question ${i + 1}`} icon={<Copy size={14} />} onClick={() => set((y) => y.questions.splice(i + 1, 0, { ...clone(x), writes: '', sure_writes: '' }))} />
              {qs.length > 1 && <IconButton size="sm" label={`Remove question ${i + 1}`} icon={<Trash size={14} />} onClick={() => set((y) => y.questions.splice(i, 1))} />}
            </div>
            <Field label="Kind" help={!model.box ? `Find in picture needs a model that can, such as Jev 1.14: ${model.name} can't.` : undefined}>
              <Pick
                label="Kind of question"
                value={x.kind}
                options={Object.entries(FLOW_ASKS)
                  .filter(([k]) => k !== 'box' || model.box || x.kind === k)
                  .map(([k, a]) => ({ value: k, label: a.label, about: a.about, icon: ASK_ICON[k] }))}
                onChange={(k) => q(i, (y) => Object.assign(y, flowBlank.question(k), { question: y.question, writes: '', sure_writes: y.sure_writes }))}
              />
            </Field>
            <FlowPrompt
              label={x.kind === 'box' ? 'What to find' : 'Question'}
              rows={2}
              value={x.question || ''}
              placeholder={x.kind === 'box' ? 'The caller’s face in the camera picture' : x.kind === 'score' ? 'How urgent is the caller’s problem?' : x.kind === 'yes_no' ? 'Is the caller in a hurry?' : 'How does the caller feel?'}
              def={def}
              onChange={(v) => q(i, (y) => (y.question = v))}
            />
            <AskBody i={i} x={x} q={q} ctx={ctx} pictured={pictured} />
            <VarPick
              label="Saves the answer in"
              help={`It saves ${FLOW_ASKS[x.kind]?.saves}.`}
              value={x.writes}
              ctx={ctx}
              kinds={FLOW_ASKS[x.kind]?.kinds}
              make={{ ...FLOW_ASKS[x.kind]?.make(x), name: (x.question || '').split(/\s+/).slice(0, 3).join('_') || 'answer', description: x.question || FLOW_ASKS[x.kind]?.label }}
              onChange={(v) => q(i, (y) => (y.writes = v))}
            />
            {FLOW_ASKS[x.kind]?.sure && (
              <VarPick
                label={FLOW_ASKS[x.kind].sure!}
                help="Optional. From 0 to 1."
                optional
                value={x.sure_writes || ''}
                ctx={ctx}
                kinds={['number']}
                make={{ kind: 'number', name: `${x.writes || 'answer'}_sure`, description: `How sure System 1 was of ${x.writes || 'the answer'}` }}
                onChange={(v) => q(i, (y) => (y.sure_writes = v))}
              />
            )}
          </section>
        ))}
        <Button size="sm" className="justify-self-start" icon={<Plus size={14} />} onClick={() => set((y) => (y.questions ||= []).push(flowBlank.question()))}>
          Add a question
        </Button>
      </div>
    </>
  );
}

/** A question's options or levels, by its kind. */
function AskBody({ i, x, q, ctx, pictured }: { i: number; x: any; q: (i: number, fn: (x: any) => void) => void; ctx: FormCtx; pictured: boolean }) {
  if (x.kind === 'box')
    return (
      <>
        {!pictured && <p className="text-xs text-error">Name a picture in what it looks at, such as @camera_now.</p>}
        <small className="text-xs text-muted">It always gives a box, even when the thing isn’t there: ask a yes-or-no question as well to know.</small>
      </>
    );
  if (x.kind === 'yes_no')
    return (
      <>
        <div className="grid gap-1.5">
          {['Yes', 'No'].map((label, j) => (
            <Option key={j} i={i} j={j} o={x.options[j] || { name: '', means: '' }} q={q} tag={label} placeholder={`Optional: what ${label.toLowerCase()} means`} />
          ))}
        </div>
        <Sure label="Say yes from" help="The probability of yes it takes. Higher: fewer, surer yeses." value={x.yes_at || 0.5} min={5} onChange={(v) => q(i, (y) => (y.yes_at = v === 0.5 ? 0 : v))} />
      </>
    );
  const choice = x.kind === 'choice' || x.kind === 'many';
  const full = !choice && x.options.length >= 10;
  const removable = x.options.length > 2 || x.options.some((y: any) => y.each !== undefined);
  return (
    <>
      <div className="grid gap-1.5">
        {x.options.map((o: any, j: number) =>
          o.each !== undefined ? (
            <Each key={j} i={i} j={j} x={x} q={q} ctx={ctx} />
          ) : (
            <Option key={j} i={i} j={j} o={o} q={q} tag={String(j + 1)} named={choice} removable={removable} placeholder={choice ? 'What it means' : j === 0 ? 'The lowest level' : j === x.options.length - 1 ? 'The highest level' : 'A higher level'} />
          ),
        )}
      </div>
      <div className="flex flex-wrap gap-2">
        {!full && (
          <Button size="sm" icon={<Plus size={14} />} onClick={() => q(i, (y) => y.options.push({ name: '', means: '' }))}>
            {choice ? 'Add an option' : 'Add a level'}
          </Button>
        )}
        {choice && (
          <Button size="sm" icon={<ArrowsClockwise size={14} />} title="One option per item of a list variable, made during the call" onClick={() => q(i, (y) => y.options.push({ each: '', name: '@item', means: '' }))}>
            Options for each item
          </Button>
        )}
      </div>
      {!choice && (
        <Seg
          label="What it saves"
          value={x.exact ? 'exact' : 'level'}
          onChange={(v) => q(i, (y) => (y.exact = v === 'exact'))}
          options={[
            { value: 'level', label: 'Nearest level', icon: <Ranking size={14} /> },
            { value: 'exact', label: 'Exact position', icon: <SlidersHorizontal size={14} /> },
          ]}
        />
      )}
      {x.kind === 'choice' && (
        <>
          <Switch label="Also ask whether any fits" hint="A yes or no asked in the same call. When none fits, the choice is not saved." checked={x.any_writes != null} onChange={(on) => q(i, (y) => (on ? (y.any_writes = '') : delete y.any_writes))} />
          {x.any_writes != null && (
            <VarPick label="Saves whether any fits in" value={x.any_writes} ctx={ctx} kinds={['label', 'string']} make={{ kind: 'label', labels: ['yes', 'no'], name: `${x.writes || 'answer'}_fits`, description: `Whether any option of ${x.writes || 'the question'} fits` }} onChange={(v) => q(i, (y) => (y.any_writes = v))} />
          )}
        </>
      )}
      {x.kind === 'many' && <Sure label="Counts as true from" help="The probability of yes it takes, for each option." value={x.yes_at || 0.5} min={5} onChange={(v) => q(i, (y) => (y.yes_at = v === 0.5 ? 0 : v))} />}
    </>
  );
}

/** One option or level: what it means, and on demand what it doesn't cover and examples. */
function Option({ i, j, o, q, tag, placeholder, named, removable }: { i: number; j: number; o: any; q: (i: number, fn: (x: any) => void) => void; tag: string; placeholder: string; named?: boolean; removable?: boolean }) {
  const [more, setMore] = useState(!!(o.not || o.examples));
  const set1 = (f: string, v: string) =>
    q(i, (y) => {
      y.options[j] = { ...(y.options[j] || { name: '', means: '' }), [f]: v };
    });
  return (
    <div className="grid gap-1.5">
      <div className="flex min-w-0 items-center gap-1.5">
        {named ? (
          <span className="w-24 shrink-0">
            <Input className="h-8 font-mono text-xs" value={o.name} placeholder="name" aria-label={`Option ${j + 1} name`} onChange={(e) => set1('name', e.target.value.toLowerCase().replace(/[^a-z0-9_]/g, '_'))} />
          </span>
        ) : (
          <span className="grid h-8 min-w-8 shrink-0 place-items-center rounded-lg bg-surface-2 px-1.5 text-xs font-medium text-ink-2">{tag}</span>
        )}
        <Input className="h-8 min-w-0 flex-1" value={o.means || ''} placeholder={placeholder} aria-label={`${named ? 'Option' : tag} ${j + 1}: what it means`} onChange={(e) => set1('means', e.target.value)} />
        <IconButton size="sm" active={more} aria-expanded={more} label="More guidance: what it doesn’t cover, and examples" icon={<SlidersHorizontal size={14} />} onClick={() => setMore(!more)} />
        {removable && <IconButton size="sm" label="Remove" icon={<X size={14} />} onClick={() => q(i, (y) => y.options.splice(j, 1))} />}
      </div>
      {more && (
        <div className="ml-2 grid gap-2 border-l-2 border-hairline pl-2.5">
          <FField label="Doesn’t cover">
            <Input className="h-8" value={o.not || ''} placeholder="Optional" onChange={(e) => set1('not', e.target.value)} />
          </FField>
          <div className="grid gap-1.5">
            <span className="text-[13px] font-medium text-ink-2">Examples</span>
            <Chips value={o.examples} label="New example" onChange={(v) => set1('examples', v)} />
          </div>
        </div>
      )}
    </div>
  );
}

/** Options made from a list during the call: one per item, named with @item and @index. */
function Each({ i, j, x, q, ctx }: { i: number; j: number; x: any; q: (i: number, fn: (x: any) => void) => void; ctx: FormCtx }) {
  const o = x.options[j] || {};
  const lists = ctx.def.variables.filter((v: any) => v.kind === 'list' && v.name);
  const set1 = (f: string, v: string) =>
    q(i, (y) => {
      y.options[j] = { ...y.options[j], [f]: v };
    });
  const list = lists.find((l: any) => `@${l.name}` === o.each);
  const items: unknown[] | null = Array.isArray(list?.default) ? list.default : null;
  const problem = flowEachProblem(o);
  const clean = (t: string) =>
    t
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_]/g, '_')
      .slice(0, 50);
  return (
    <div className="grid gap-2 rounded-xl bg-canvas-soft p-2.5">
      <div className="flex flex-wrap items-center gap-1.5 text-[13px] text-ink-2">
        <span className="font-mono text-xs text-muted">for @index, @item in</span>
        {lists.length ? (
          <Pick label="List" value={(o.each || '').replace(/^@/, '')} placeholder="@list" options={lists.map((l: any) => ({ value: l.name, label: `@${l.name}`, color: FLOW_TYPES.list.color, about: l.description }))} onChange={(n) => set1('each', `@${n}`)} />
        ) : (
          <small className="text-xs text-error">Add a list variable first, in Variables.</small>
        )}
        <IconButton size="sm" className="ml-auto" label="Remove these options" icon={<X size={14} />} onClick={() => q(i, (y) => y.options.splice(j, 1))} />
      </div>
      {list && <small className="text-xs text-muted">{items?.length ? `${items.length} item${items.length === 1 ? '' : 's'} to start with; the call's own when it has them.` : 'Filled during the call. With no items then, the step fails.'}</small>}
      <FField label="Each option’s name" help="With @item (the item, or @item.field) or @index (its place, from 1). Name each candidate, not just its place.">
        <Input className="h-8 font-mono text-xs" value={o.name || ''} placeholder="@item" onChange={(e) => set1('name', e.target.value)} />
      </FField>
      <FField label="What each means">
        <Input className="h-8" value={o.means || ''} placeholder="they mean @item, option @index" onChange={(e) => set1('means', e.target.value)} />
      </FField>
      {problem ? (
        <small className="text-xs text-error">{problem}</small>
      ) : items?.length ? (
        <div className="grid gap-1 text-xs">
          <small className="text-muted">As System 1 gets them, from its first items:</small>
          {items.slice(0, 6).map((it, k) => (
            <div key={k} className="flex min-w-0 gap-2">
              <span className="shrink-0 font-mono text-accent">{clean(flowEachName(o.name, it, k + 1))}</span>
              <span className="min-w-0 truncate text-body">{flowEachName(o.means, it, k + 1)}</span>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** An AI call: the LLM answers a prompt, or System 1 answers typed questions. */
export function AiForm({ s, ctx, remove }: ElementFormProps) {
  const set: Set1 = (fn) => ctx.change((d) => fn(flowState(s.name, d)));
  const sys1 = s.engine === 'system1';
  return elementPanel(
    s,
    ctx,
    deleteBtn(ctx, () => remove(s.name)),
    <>
      <Note icon={sys1 ? <Lightning size={14} /> : <Brain size={14} />}>{sys1 ? 'System 1 answers your typed questions in about a second and saves each answer.' : 'Asks the AI model in silence and saves its answer.'}</Note>
      <NameField s={s} ctx={ctx} />
      <AiBody s={s} set={set} ctx={ctx} name={s.name} />
      <NumberBox label="Longest wait, in seconds" help="0 means 10 seconds. After that, the call counts as failed." value={Math.round((s.timeout_ms || 0) / 1000)} onChange={(v) => set((x) => (x.timeout_ms = v * 1000))} />
      <GoesPick label="Then goes to" value={s.next} self={s.name} ctx={ctx} onChange={(v) => set((x) => (x.next = v))} />
      <FailPick label="Fail node" help={sys1 ? 'Where it goes if it fails, takes too long or isn’t sure enough.' : 'Where it goes if it fails or takes too long.'} value={s.on_error || ''} self={s.name} ctx={ctx} onChange={(v) => set((x) => (x.on_error = v))} />
    </>,
  );
}

/** One job of parallel work: an AI call, a tool or a calculation. */
export function JobForm({ s, index: i, ctx, removeJob }: { s: any; index: number; ctx: FormCtx; removeJob: (fork: string, i: number) => void }) {
  const w = s.work[i];
  const kind = flowJobKind(w);
  const look = flowJobLook(w);
  const set: Set1 = (fn) => ctx.change((d) => fn(flowState(s.name, d).work[i]));
  const first = ctx.tools.find((t) => t.enabled && t.name)?.name || '';
  const def = ctx.def;
  return (
    <Panel title={flowJobTitle(w, i)} icon={<Glyph name={look.icon} size={18} />} color={look.color} close={ctx.close} locked={ctx.locked} footer={deleteBtn(ctx, () => removeJob(s.name, i))}>
      <Note icon={<Glyph name="arrows-split" size={14} weight="regular" />}>{`Runs at the same time as the other jobs of ${flowTitle(s.name)}. Its Combine decides what a failure does.`}</Note>
      <Field label="Kind">
        <Pick
          label="Kind of job"
          value={kind === 'ai' ? 'ai' : 'func'}
          onChange={(k) => set((x) => Object.assign(x, flowBlank.job(k === 'ai' ? 'ai' : 'calc'), { writes: x.writes, position: x.position }))}
          options={Object.entries(FLOW_JOBS).map(([k, j]) => ({ value: k, label: j.add, about: j.about, icon: <Glyph name={j.icon} size={14} weight="regular" /> }))}
        />
      </Field>
      {kind === 'ai' && <AiBody s={w} set={set} ctx={ctx} name={w.writes || `${s.name}_job`} />}
      {kind !== 'ai' && (
        <Field label="Does">
          <Pick
            label="What it does"
            value={kind}
            onChange={(m) =>
              set((x) => {
                x.kind = m;
                x.writes = '';
                if (m === 'tool') {
                  x.tool = x.tool || first;
                  x.args = '';
                  x.arguments = flowArgsStored(flowToolArgs(ctx.tools, x.tool));
                }
              })
            }
            options={['tool', 'calc'].map((k) => ({ value: k, label: FLOW_FUNC_MODES[k].label, about: FLOW_FUNC_MODES[k].about, icon: FUNC_ICON[k] }))}
          />
        </Field>
      )}
      {kind === 'calc' && (
        <>
          <FlowPrompt kind="calc" label="Calculation" help="Number variables, numbers, + - * / and brackets." rows={2} value={w.calc || ''} placeholder="@price * @quantity" def={def} onChange={(v) => set((x) => (x.calc = v))} />
          <VarPick label="Saves the result in" value={w.writes} ctx={ctx} kinds={['number']} make={{ kind: 'number', name: 'result', description: 'A worked-out number' }} onChange={(v) => set((x) => (x.writes = v))} />
        </>
      )}
      {kind === 'tool' && (
        <>
          <ToolPick s={w} set={set} ctx={ctx} />
          <ToolArgs s={w} set={set} ctx={ctx} />
          <VarPick label="Saves its result in" value={w.writes} ctx={ctx} make={{ kind: 'string', name: w.tool || 'result', description: `What ${w.tool || 'the tool'} returns` }} onChange={(v) => set((x) => (x.writes = v))} />
        </>
      )}
    </Panel>
  );
}
