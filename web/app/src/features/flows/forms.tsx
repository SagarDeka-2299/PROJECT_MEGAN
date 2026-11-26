// The editor's side panel: one form per kind of element, a job, the flow's
// variables and schemas (classic FlowStateForm, FlowBranchForm, FlowForkForm,
// FlowJobForm, FlowGatherForm, FlowAiForm, FlowVariables, FlowSchemas,
// FlowTypeEditor, FlowDefault, FlowElements). AI calls, Function steps and
// what both share live in aiForms.tsx.

import { CaretDown, CaretRight, Calculator, LockSimple, Plus, Quotes, Sparkle, TextAa, Trash, X } from '@phosphor-icons/react';
import { useEffect, useState, type ReactNode } from 'react';
import { Button, IconButton, Input, Select, Switch, Textarea, cn } from '../../components/ui';
import { connection } from '../../lib/connection';
import { PromptBox } from './PromptBox';
import { AiForm, FailPick, FuncForm, JobForm, OffTopicField } from './aiForms';
import { Pick } from './Pick';
import type { StepModel } from './stepModel';
import { Glyph } from './icons';
import {
  FLOW_ENDS,
  FLOW_JOBS,
  FLOW_MEDIA,
  FLOW_REQUIRED,
  FLOW_TYPES,
  flowAll,
  flowBlank,
  flowBlankVar,
  flowColor,
  flowComputed,
  flowExprError,
  flowExprType,
  flowGlyph,
  flowHasRoom,
  flowJobLook,
  flowJobTitle,
  flowKind,
  flowNewSchema,
  flowOutside,
  flowPaths,
  flowRename,
  flowRenameVar,
  flowState,
  flowTakes,
  flowTitle,
  flowTypeProblem,
  flowValueError,
  type FlowDef,
  type Picked,
  type ToolLike,
} from './model';

export interface FormCtx {
  def: FlowDef;
  locked: boolean;
  tools: ToolLike[];
  /** Change the flow: `fn` gets a copy to mutate (one undo step). */
  change: (fn: (d: FlowDef) => void) => void;
  select: (p: Picked | null) => void;
  close: () => void;
  /** The LLM's and System 1's models (what AI steps can take). */
  models?: { llm: StepModel; judge: StepModel };
  /** Open the variables or schemas pane. */
  pane?: (p: 'variables' | 'schemas') => void;
}

const notify = (t: string) => connection.notify(t, 'info');

// ── Building blocks ──

export function Panel({ title, icon, color, close, footer, locked, children }: { title: string; icon: ReactNode; color: string; close: () => void; footer?: ReactNode; locked?: boolean; children: ReactNode }) {
  return (
    <aside aria-label={title} className="absolute inset-x-2 bottom-16 top-16 z-[6] flex flex-col overflow-hidden rounded-2xl border border-hairline bg-surface shadow-[0_2px_6px_rgba(12,10,9,0.08),0_16px_44px_rgba(12,10,9,0.16)] sm:inset-x-auto sm:right-3.5 sm:w-[372px]">
      <div className="flex flex-none items-center gap-2.5 py-2.5 pl-3.5 pr-2 text-white" style={{ background: color }}>
        <span className="inline-flex" aria-hidden>
          {icon}
        </span>
        <b className="min-w-0 flex-1 truncate text-sm font-semibold">{title}</b>
        <button type="button" aria-label="Close" onClick={close} className="grid size-8 place-items-center rounded-full hover:bg-white/20">
          <X size={16} />
        </button>
      </div>
      <fieldset disabled={locked} className="m-0 grid min-h-0 min-w-0 flex-1 content-start gap-4 overflow-y-auto border-0 p-3.5">
        {children}
      </fieldset>
      <div className="flex flex-none items-center justify-end gap-2 border-t border-hairline px-3.5 py-2.5">
        {footer}
        <Button size="sm" variant="ink" onClick={close}>
          Done
        </Button>
      </div>
    </aside>
  );
}

export function FField({ label, help, error, children }: { label: string; help?: ReactNode; error?: string | null; children: ReactNode }) {
  return (
    <label className="grid min-w-0 gap-1.5 text-[13px] font-medium text-ink-2">
      <span>{label}</span>
      {children}
      {error ? <small className="text-xs font-normal text-error">{error}</small> : help && <small className="text-xs font-normal text-muted">{help}</small>}
    </label>
  );
}

export function Note({ icon, children }: { icon?: ReactNode; children: ReactNode }) {
  return (
    <p className="flex gap-2 rounded-xl bg-canvas-soft p-2.5 text-[13px] leading-snug text-body">
      {icon && <span className="mt-0.5 text-muted">{icon}</span>}
      <span>{children}</span>
    </p>
  );
}

/** Two choices as a segmented control. */
export function Seg<T extends string>({ label, value, options, onChange }: { label: string; value: T; options: { value: T; label: string; icon: ReactNode }[]; onChange: (v: T) => void }) {
  return (
    <div role="radiogroup" aria-label={label} className="grid grid-cols-2 gap-0.5 rounded-xl bg-surface-2 p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          onClick={() => onChange(o.value)}
          className={cn('inline-flex h-8 items-center justify-center gap-1.5 rounded-[10px] text-[13px] font-medium', o.value === value ? 'bg-surface text-ink shadow-sm' : 'text-muted hover:text-ink')}
        >
          {o.icon}
          {o.label}
        </button>
      ))}
    </div>
  );
}

export interface CapOption {
  value: string;
  label?: string;
  color?: string;
  title?: string;
}

/** Values as capsules: one to pick (clearable) or `many`. A colour says what kind each is. */
export function Caps({ label, help, options, value, onChange, clearable, many }: { label?: string; help?: ReactNode; options: CapOption[]; value: string | string[]; onChange: (v: any) => void; clearable?: boolean; many?: boolean }) {
  const on = (v: string) => (many ? (value as string[]).includes(v) : value === v);
  const pick = (v: string) => (many ? onChange(on(v) ? (value as string[]).filter((x) => x !== v) : [...(value as string[]), v]) : onChange(on(v) && clearable ? '' : v));
  return (
    <div className="grid gap-1.5">
      {label && <span className="text-[13px] font-medium text-ink-2">{label}</span>}
      {options.length ? (
        <div role={many ? 'group' : 'radiogroup'} aria-label={label} className="flex flex-wrap gap-1.5">
          {options.map((o) => (
            <button
              key={o.value}
              type="button"
              role={many ? 'checkbox' : 'radio'}
              aria-checked={on(o.value)}
              title={o.title}
              onClick={() => pick(o.value)}
              className={cn('inline-flex h-[30px] items-center gap-1.5 whitespace-nowrap rounded-full border px-3 text-[13px] font-medium transition-colors', on(o.value) ? 'text-ink' : 'border-hairline text-ink-2 hover:border-hairline-strong')}
              style={on(o.value) ? { borderColor: o.color || 'var(--accent)', background: `color-mix(in srgb, ${o.color || 'var(--accent)'} 18%, var(--surface))` } : undefined}
            >
              {o.color && <span className="size-2 rounded-full" style={{ background: o.color }} aria-hidden />}
              {o.label ?? o.value}
            </button>
          ))}
        </div>
      ) : (
        <small className="text-xs text-muted">Nothing to choose from yet.</small>
      )}
      {help && <small className="text-xs text-muted">{help}</small>}
    </div>
  );
}

export const varOption = (def: FlowDef, name: string): CapOption => ({ value: name, label: name, color: FLOW_TYPES[def.variables.find((v: any) => v.name === name)?.kind]?.color });
export const varOptions = (def: FlowDef, also?: string) => [...new Set([also, ...def.variables.map((v: any) => v.name)])].filter(Boolean).map((n) => varOption(def, n as string));
export const toolOptions = (tools: ToolLike[], value: string): CapOption[] => {
  const on = tools.filter((x) => x.enabled && x.name).map((x) => x.name);
  return [...new Set([value, ...on])].filter(Boolean).map((n) => ({ value: n, title: on.includes(n) ? undefined : 'Not an enabled tool' }));
};

export function Goes({ label, help, value, self, def, onChange }: { label: string; help?: string; value: string; self: string; def: FlowDef; onChange: (v: string) => void }) {
  const options = flowAll(def).filter((x) => flowTakes(x) && x.name !== self && (x.name === value || flowHasRoom(x, def)));
  return <Caps label={label} help={help} clearable value={value} onChange={onChange} options={options.map((x) => ({ value: x.name, label: flowTitle(x.name), color: flowColor(x) }))} />;
}

export function VarChips({ label, help, value, def, onChange, names }: { label: string; help?: string; value: string[]; def: FlowDef; onChange: (v: string[]) => void; names?: string[] }) {
  const list = names || def.variables.map((v: any) => v.name).filter(Boolean);
  return <Caps label={label} help={help} many value={value} onChange={onChange} options={list.map((n: string) => varOption(def, n))} />;
}

/**
 * A prompt box with the flow's own @variables (`kind`: a condition or a
 * calculation, type-checked). `media`: the call's media are offered too (true:
 * all; a set: those of these model inputs).
 */
export function FlowPrompt({ label, help, value, rows = 3, placeholder, def, step, kind, media, onChange }: { label: ReactNode; help?: ReactNode; value: string; rows?: number; placeholder?: string; def: FlowDef; step?: boolean; kind?: 'cond' | 'calc'; media?: Set<string> | true; onChange: (v: string) => void }) {
  const all = flowPaths(def);
  const typed = kind === 'calc' ? all.filter((x) => x.v.kind === 'number') : kind === 'cond' ? all.filter((x) => flowExprType(x.v).k !== 'object' || x.v.nullable) : all;
  const items = typed.map((x) => ({ name: x.name, about: x.about }));
  if (step) items.push({ name: 'turns_left', about: 'Turns left in this step' }, { name: 'current_state', about: 'The step the call is in' });
  if (media) items.push(...FLOW_MEDIA.filter((m) => media === true || media.has(m.input)).map((m) => ({ name: m.name, about: m.about })));
  const known = new Set([...all.map((x) => x.name), ...items.map((x) => x.name)]);
  const error = kind && value.trim() ? flowExprError(def, value, kind) : null;
  return <PromptBox label={label} hint={help} value={value} rows={rows} placeholder={placeholder} items={items} known={known} strict={!!kind} error={error} onChange={onChange} />;
}

/** An element's name: changed everywhere it is linked from when you leave the box. */
export function NameField({ s, ctx }: { s: any; ctx: FormCtx }) {
  const [text, setText] = useState(flowTitle(s.name));
  useEffect(() => setText(flowTitle(s.name)), [s.name]);
  const commit = () => {
    const to = text.trim().toLowerCase().replace(/[^a-z0-9_]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 50);
    if (!to || to === s.name) return setText(flowTitle(s.name));
    if (flowState(to, ctx.def)) {
      setText(flowTitle(s.name));
      return notify('Another step has that name');
    }
    ctx.change((d) => flowRename(d, s.name, to));
    ctx.select({ node: to });
  };
  return (
    <FField label="Name">
      <Input spellCheck={false} value={text} onChange={(e) => setText(e.target.value)} onBlur={commit} onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()} />
    </FField>
  );
}

export function NumberBox({ label, help, value, onChange }: { label: string; help: string; value: number; onChange: (v: number) => void }) {
  return (
    <FField label={label} help={help}>
      <Input type="number" min={0} value={value} onChange={(e) => onChange(Math.max(0, +e.target.value || 0))} />
    </FField>
  );
}

export const deleteBtn = (ctx: FormCtx, run: () => void) =>
  !ctx.locked && (
    <Button size="sm" variant="ghost" className="mr-auto text-error" icon={<Trash size={14} />} onClick={run}>
      Delete
    </Button>
  );

// ── The forms ──

export interface ElementFormProps {
  s: any;
  ctx: FormCtx;
  remove: (name: string) => void;
}

export const elementPanel = (s: any, ctx: FormCtx, footer: ReactNode, children: ReactNode) => (
  <Panel title={flowTitle(s.name)} icon={<Glyph name={flowGlyph(s)} size={18} />} color={flowColor(s)} close={ctx.close} footer={footer} locked={ctx.locked}>
    {children}
  </Panel>
);

export function StepForm({ s, ctx, remove }: ElementFormProps) {
  const req = FLOW_REQUIRED[s.name];
  const inFlow = !flowOutside(s.name);
  const [mode, setMode] = useState<'instruction' | 'say'>(s.say.trim() ? 'say' : 'instruction');
  const fixed = mode === 'say';
  const set = (fn: (x: any) => void) => ctx.change((d) => fn(flowState(s.name, d)));
  const switchMode = (m: 'instruction' | 'say') => {
    if (m === mode) return;
    setMode(m);
    set((x) => {
      if (m === 'say') {
        x.say = x.instruction;
        x.instruction = '';
      } else {
        x.instruction = x.say;
        x.say = '';
      }
    });
  };
  const def = ctx.def;
  const asked = def.variables.filter((v: any) => v.name && !flowComputed(def, v.name)).map((v: any) => v.name);
  return elementPanel(
    s,
    ctx,
    !req && deleteBtn(ctx, () => remove(s.name)),
    <>
      {req && <Note icon={<LockSimple size={14} />}>{req.note}</Note>}
      {!req && <NameField s={s} ctx={ctx} />}
      <div className="grid gap-1.5">
        <span className="text-[13px] font-medium text-ink-2">What happens here</span>
        <Seg label="What happens here" value={mode} onChange={switchMode} options={[{ value: 'instruction', label: 'VESPER decides', icon: <Sparkle size={14} /> }, { value: 'say', label: 'Exact words', icon: <Quotes size={14} /> }]} />
      </div>
      <FlowPrompt
        key={mode}
        label={fixed ? 'VESPER says' : 'Instruction'}
        help={fixed ? 'Said exactly as written, once.' : 'What VESPER works on in this step.'}
        rows={4}
        value={fixed ? s.say : s.instruction}
        placeholder={fixed ? 'Thanks for calling. How can I help?' : 'Find out what the caller needs.'}
        def={def}
        step
        onChange={(v) => set((x) => (x[fixed ? 'say' : 'instruction'] = v))}
      />
      {inFlow && <VarChips label="Collects" help="What the caller has to give before moving on." value={s.collects} def={def} names={asked} onChange={(v) => set((x) => (x.collects = v))} />}
      {inFlow && (
        <FField label="Move on when" help="In words, judged from the conversation. Empty: as soon as it has what it collects, or with nothing to collect, once its reply has been heard.">
          <Textarea
            rows={2}
            value={s.until}
            placeholder="The caller agreed to talk"
            onChange={(e) =>
              set((x) => {
                x.until = e.target.value;
                if (!e.target.value.trim()) x.until_reads = [];
              })
            }
          />
        </FField>
      )}
      {inFlow && s.until.trim() && <VarChips label="Ask again when these change" value={s.until_reads} def={def} onChange={(v) => set((x) => (x.until_reads = v))} />}
      {inFlow && <Goes label="Then goes to" value={s.next} self={s.name} def={def} onChange={(v) => set((x) => (x.next = v))} />}
      {inFlow && <Switch label="Read back" hint="No leaving until the values are read aloud and the caller agrees." checked={!!s.confirm} onChange={(v) => set((x) => (x.confirm = v))} />}
      {inFlow && s.confirm && <FlowPrompt label="What to read" help="Empty: the names and their values." rows={2} value={s.confirm_say} placeholder="So that’s @first_name on @slot. Is that right?" def={def} step onChange={(v) => set((x) => (x.confirm_say = v))} />}
      {inFlow && <Switch label="Interruptible" hint="Off: the caller can’t cut in, and it is said in full." checked={!s.uninterruptible} onChange={(v) => set((x) => (x.uninterruptible = !v))} />}
      {inFlow && <OffTopicField s={s} set={set} ctx={ctx} />}
      {!FLOW_ENDS.includes(s.name) && <NumberBox label="Turns allowed here" help={inFlow ? '0 means no limit. When they run out, it goes to its fail node.' : '0 means no limit. When they run out, the call fails.'} value={s.turn_budget} onChange={(v) => set((x) => (x.turn_budget = v))} />}
      {inFlow && <FailPick label="Fail node" help={s.turn_budget > 0 ? 'Where it goes when its turns run out.' : 'Where it goes when its turns run out: set Turns allowed here.'} value={s.on_fail || ''} self={s.name} ctx={ctx} onChange={(v) => set((x) => (x.on_fail = v))} />}
    </>,
  );
}

export function BranchForm({ s, ctx, remove }: ElementFormProps) {
  const set = (fn: (x: any) => void) => ctx.change((d) => fn(flowState(s.name, d)));
  const fuzzy = s.type === 'fuzzy';
  const def = ctx.def;
  return elementPanel(
    s,
    ctx,
    deleteBtn(ctx, () => remove(s.name)),
    <>
      <NameField s={s} ctx={ctx} />
      <div className="grid gap-1.5">
        <span className="text-[13px] font-medium text-ink-2">Decides by</span>
        <Seg
          label="Decides by"
          value={fuzzy ? 'fuzzy' : 'concrete'}
          onChange={(t) =>
            set((x) => {
              if (x.type === t) return;
              x.type = t;
              if (t === 'concrete') x.reads = [];
              x.paths.forEach((p: any) => (p.if = ''));
            })
          }
          options={[
            { value: 'concrete', label: 'Values', icon: <Calculator size={14} /> },
            { value: 'fuzzy', label: 'Meaning', icon: <Sparkle size={14} /> },
          ]}
        />
        <small className="text-xs text-muted">{fuzzy ? 'VESPER picks the path that fits, from the conversation.' : 'The first path whose conditions hold is taken.'}</small>
      </div>
      {s.paths.map((p: any, i: number) => (
        <div key={i} className="grid gap-2 rounded-xl border border-hairline p-2.5">
          <div className="flex items-center justify-between">
            <b className="text-[13px] font-semibold text-ink">{`Path ${i + 1}`}</b>
            <IconButton size="sm" label={`Delete path ${i + 1}`} icon={<Trash size={14} />} onClick={() => set((x) => x.paths.splice(i, 1))} />
          </div>
          {fuzzy ? (
            <FField label="When">
              <Textarea rows={2} value={p.if} placeholder="They are in a hurry" onChange={(e) => set((x) => (x.paths[i].if = e.target.value))} />
            </FField>
          ) : (
            <FlowPrompt label="When" kind="cond" rows={2} value={p.if} placeholder='@team_size >= 50 && @plan == "pro"' help='Variables, && || ! == != > >= < <=, brackets, and numbers or "text" to compare with. null for no value.' def={def} onChange={(v) => set((x) => (x.paths[i].if = v))} />
          )}
          <Goes label="Goes to" value={p.to} self={s.name} def={def} onChange={(v) => set((x) => (x.paths[i].to = v))} />
        </div>
      ))}
      <Button size="sm" className="justify-self-start" icon={<Plus size={14} />} onClick={() => set((x) => x.paths.push({ if: '', to: '' }))}>
        Add a path
      </Button>
      <Goes label="Otherwise goes to" help="When no path fits." value={s.else} self={s.name} def={def} onChange={(v) => set((x) => (x.else = v))} />
      {fuzzy && <VarChips label="Decide again when these change" value={s.reads} def={def} onChange={(v) => set((x) => (x.reads = v))} />}
    </>,
  );
}

export function ForkForm({ s, ctx, remove }: ElementFormProps) {
  const set = (fn: (x: any) => void) => ctx.change((d) => fn(flowState(s.name, d)));
  const def = ctx.def;
  return elementPanel(
    s,
    ctx,
    deleteBtn(ctx, () => remove(s.name)),
    <>
      <Note icon={<Glyph name="arrows-split" size={14} weight="regular" />}>These jobs run at once, in silence. Its Combine waits for all of them.</Note>
      <NameField s={s} ctx={ctx} />
      <Caps label="Results go to" clearable value={s.gather} onChange={(v) => set((x) => (x.gather = v))} options={def.gathers.map((g: any) => ({ value: g.name, label: flowTitle(g.name), color: flowColor(g) }))} />
      <FField label="Said while it works" help="Optional. It keeps the caller company during a long wait.">
        <Input value={s.say} placeholder="Give me a moment." onChange={(e) => set((x) => (x.say = e.target.value))} />
      </FField>
      <div className="grid gap-1.5">
        <span className="text-[13px] font-medium text-ink-2">Jobs</span>
        <ul className="grid gap-1">
          {s.work.map((w: any, i: number) => (
            <li key={i}>
              <button type="button" onClick={() => ctx.select({ node: s.name, job: i })} className="flex w-full items-center gap-2 rounded-xl bg-canvas-soft p-2.5 text-left text-[13px] text-ink-2 hover:bg-surface-2">
                <span className="grid size-5 place-items-center rounded-full text-white" style={{ background: flowJobLook(w).color }}>
                  <Glyph name={flowJobLook(w).icon} size={12} />
                </span>
                {flowJobTitle(w, i)}
                <CaretRight size={12} className="ml-auto text-muted" />
              </button>
            </li>
          ))}
        </ul>
      </div>
      <div className="flex flex-wrap gap-2">
        {Object.entries(FLOW_JOBS).map(([k, j]) => (
          <Button
            key={k}
            size="sm"
            title={j.about}
            icon={<Glyph name={j.icon} size={14} />}
            onClick={() => {
              set((x) => x.work.push(flowBlank.job(k === 'func' ? 'calc' : 'ai')));
              ctx.select({ node: s.name, job: s.work.length });
            }}
          >
            {j.add}
          </Button>
        ))}
      </div>
    </>,
  );
}

export function GatherForm({ s, ctx, remove }: ElementFormProps) {
  const set = (fn: (x: any) => void) => ctx.change((d) => fn(flowState(s.name, d)));
  const [mode, setModeState] = useState<'template' | 'calc'>((s.calc || '').trim() ? 'calc' : 'template');
  const def = ctx.def;
  const joins = def.forks.some((f: any) => f.gather === s.name);
  const pick = (m: 'template' | 'calc') => {
    setModeState(m);
    set((x) => {
      x[m === 'calc' ? 'template' : 'calc'] = '';
      x.writes = x[m].trim() ? x.writes : '';
    });
  };
  const write = (key: string, v: string) =>
    set((x) => {
      x[key] = v;
      if (!v.trim()) x.writes = '';
    });
  return elementPanel(
    s,
    ctx,
    deleteBtn(ctx, () => remove(s.name)),
    <>
      <Note icon={<Glyph name="arrows-merge" size={14} weight="regular" />}>Paths meet here and go on as one. If a value it needs is missing, its result stays empty and the call goes on.</Note>
      <NameField s={s} ctx={ctx} />
      <Seg
        label="What it makes"
        value={mode}
        onChange={pick}
        options={[
          { value: 'template', label: 'Template', icon: <TextAa size={14} /> },
          { value: 'calc', label: 'Calculate', icon: <Calculator size={14} /> },
        ]}
      />
      <FlowPrompt
        key={mode}
        kind={mode === 'calc' ? 'calc' : undefined}
        label={mode === 'calc' ? 'Calculation' : 'Template'}
        help={mode === 'calc' ? 'Number variables, numbers, + - * / and brackets. Empty: paths only meet here.' : 'Text with @variables filled in, no AI involved. Empty: paths only meet here.'}
        rows={3}
        value={s[mode] || ''}
        placeholder={mode === 'calc' ? '(@price + @tax) * @quantity' : '@benefit. @rollout.'}
        def={def}
        onChange={(v) => write(mode, v)}
      />
      {(s[mode] || '').trim() && (
        <Caps
          label="Saves the result in"
          help={mode === 'calc' ? 'A number variable.' : undefined}
          clearable
          value={s.writes}
          onChange={(v) => set((x) => (x.writes = v))}
          options={varOptions(def, s.writes).filter((o) => mode !== 'calc' || o.value === s.writes || def.variables.find((v: any) => v.name === o.value)?.kind === 'number')}
        />
      )}
      {joins && (
        <FField label="Goes on when">
          <Pick
            label="Goes on when"
            value={s.wait === 'any' ? 'any' : 'all'}
            onChange={(v) => set((x) => (x.wait = v === 'any' ? 'any' : ''))}
            options={[
              { value: 'all', label: 'All succeed', about: 'Every job must succeed. The first failure is the work failing' },
              { value: 'any', label: 'Any one succeeds', about: 'On as soon as one succeeds; the rest are stopped' },
            ]}
          />
        </FField>
      )}
      {joins && <NumberBox label="Longest wait for parallel work, in seconds" help="0 means 10 seconds. Out of time is the work failing." value={Math.round(s.timeout_ms / 1000)} onChange={(v) => set((x) => (x.timeout_ms = v * 1000))} />}
      {joins && <FailPick label="Fail node" help={s.wait === 'any' ? 'Where it goes if every job fails, or time runs out.' : 'Where it goes if a job fails, or time runs out.'} value={s.on_fail || ''} self={s.name} ctx={ctx} onChange={(v) => set((x) => (x.on_fail = v))} />}
      <Goes label="Then goes to" value={s.next} self={s.name} def={def} onChange={(v) => set((x) => (x.next = v))} />
    </>,
  );
}

/** The form for an element, by its kind. */
export const formFor = (s: any) => ({ node: StepForm, branch: BranchForm, fork: ForkForm, gather: GatherForm, ai: AiForm, func: FuncForm })[flowKind(s)];
export { JobForm };

// ── Variables and schemas ──

const TYPE_OPTIONS = Object.entries(FLOW_TYPES).map(([value, x]) => ({ value, label: x.label }));

function TypeSelect({ label, value, options, onChange }: { label: string; value: string; options: { value: string; label: string }[]; onChange: (v: string) => void }) {
  return (
    <Select aria-label={label} value={value} onChange={(e) => onChange(e.target.value)} className="h-8 w-auto pr-7 text-[13px]">
      {options.map((o) => (
        <option key={o.value} value={o.value}>
          {o.label}
        </option>
      ))}
    </Select>
  );
}

/** A name that commits when you leave the box (Escape keeps the old one). */
function EditName({ value, label, placeholder, onChange }: { value: string; label: string; placeholder: string; onChange: (v: string) => void }) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  return (
    <Input
      aria-label={label}
      placeholder={placeholder}
      spellCheck={false}
      value={draft}
      className="h-8 font-mono text-[13px] font-semibold"
      onChange={(e) => setDraft(e.target.value.replace(/[^A-Za-z0-9_]/g, '_').slice(0, 50))}
      onKeyDown={(e) => {
        if (e.key === 'Enter') (e.target as HTMLInputElement).blur();
        if (e.key === 'Escape') {
          setDraft(value);
          e.stopPropagation();
        }
      }}
      onBlur={() => draft !== value && draft && onChange(draft)}
    />
  );
}

/** What a variable starts as. */
function DefaultField({ v, def, set }: { v: any; def: FlowDef; set: (fn: (o: any) => void) => void }) {
  const shown = (x: unknown) => (x == null ? '' : JSON.stringify(x));
  const [text, setText] = useState(shown(v.default));
  const [bad, setBad] = useState(false);
  const key = JSON.stringify(v.default);
  useEffect(() => {
    if (!bad) setText(shown(v.default));
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps
  const help = v.nullable !== false ? 'Empty means null.' : 'It can’t be null, so it needs one.';
  const wrong = flowTypeProblem(def, v);
  const note = bad ? 'That isn’t valid JSON yet' : wrong && (v.default != null || v.nullable === false) ? wrong : null;
  const put = (x: unknown) =>
    set((o) => {
      if (x === '' || x == null) delete o.default;
      else o.default = x;
    });
  if (v.kind === 'label') return <Caps label="Default" help={note || help} clearable value={v.default ?? ''} onChange={put} options={(v.labels || []).map((l: string) => ({ value: l }))} />;
  return (
    <FField label="Default" error={note} help={help}>
      {v.kind === 'custom' ? (
        <Textarea
          rows={2}
          spellCheck={false}
          className="font-mono text-[12.5px]"
          placeholder={v.nullable !== false ? 'null' : '{ "field": "value" }'}
          value={text}
          onChange={(e) => {
            const t = e.target.value;
            setText(t);
            if (!t.trim()) {
              setBad(false);
              return put('');
            }
            try {
              put(JSON.parse(t));
              setBad(false);
            } catch {
              setBad(true);
            }
          }}
        />
      ) : (
        <Input type={v.kind === 'number' ? 'number' : 'text'} placeholder={v.nullable !== false ? 'null' : 'Required'} value={v.default ?? ''} onChange={(e) => put(v.kind === 'number' && e.target.value !== '' ? +e.target.value : e.target.value)} />
      )}
    </FField>
  );
}

/** A list's items or a map's entries, as chips with a way to add more. */
function Elements({ v, def, set }: { v: any; def: FlowDef; set: (fn: (o: any) => void) => void }) {
  const map = v.kind === 'map';
  const [a, setA] = useState('');
  const [b, setB] = useState('');
  const [err, setErr] = useState('');
  const items: any[] = map ? Object.entries(v.default || {}) : v.default || [];
  const store = (x: any) =>
    set((o) => {
      const none = map ? !Object.keys(x).length : !x.length;
      if (none && o.nullable !== false) delete o.default;
      else o.default = x;
    });
  const typed = (kind: string, text: string) => (kind === 'number' && text.trim() && !Number.isNaN(+text) ? +text : text.trim());
  const add = () => {
    setErr('');
    if (!a.trim() || (map && !b.trim())) return;
    let next: any;
    if (map) next = { ...(v.default || {}), [a.trim()]: typed(v.value, b) };
    else {
      const item = typed(v.item, a);
      if (items.includes(item)) return setA('');
      next = [...items, item];
    }
    const wrong = flowValueError(def, { ...v, name: v.name || 'It' }, next);
    if (wrong) return setErr(wrong);
    store(next);
    setA('');
    setB('');
  };
  const remove = (i: number) => {
    if (map) {
      const next = { ...v.default };
      delete next[items[i][0]];
      store(next);
    } else store(items.filter((_, j) => j !== i));
  };
  return (
    <div className="grid gap-1.5">
      {items.length > 0 && (
        <ul className="flex flex-wrap gap-1.5" aria-label={map ? 'Entries' : 'Items'}>
          {items.map((x, i) => (
            <li key={map ? x[0] : `${i}${x}`} className="inline-flex h-7 max-w-full items-center gap-1 rounded-full bg-surface-2 pl-3 pr-1 text-[13px]">
              <span className="truncate">{map ? `${x[0]} → ${String(x[1])}` : String(x)}</span>
              <button type="button" aria-label={`Remove ${map ? x[0] : String(x)}`} onClick={() => remove(i)} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3">
                <X size={11} />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="flex gap-1.5">
        <Input aria-label={map ? 'New key' : 'New item'} placeholder={map ? 'Key' : 'New item'} value={a} onChange={(e) => (setA(e.target.value), setErr(''))} onKeyDown={(e) => e.key === 'Enter' && (e.preventDefault(), add())} className="h-8" />
        {map && <Input aria-label="New value" placeholder="Value" value={b} onChange={(e) => (setB(e.target.value), setErr(''))} onKeyDown={(e) => e.key === 'Enter' && (e.preventDefault(), add())} className="h-8" />}
        <Button size="sm" icon={<Plus size={14} />} onClick={add}>
          Add
        </Button>
      </div>
      {err && <small className="text-xs text-error">{err}</small>}
    </div>
  );
}

function TypeEditor({ v, def, set, within, newSchema, tucked }: { v: any; def: FlowDef; set: (fn: (o: any) => void) => void; within?: string; newSchema: () => void; tucked?: boolean }) {
  const usesLabels = v.kind === 'label' || (v.kind === 'list' && v.item === 'label') || (v.kind === 'map' && v.value === 'label');
  const schemas = (def.schemas || []).filter((s: any) => s.name && s.name !== within);
  return (
    <>
      {v.kind === 'list' && (
        <FField label="Inside the list">
          <TypeSelect
            label="Inside the list"
            value={v.item || 'string'}
            options={TYPE_OPTIONS.filter((o) => ['string', 'number', 'label'].includes(o.value))}
            onChange={(k) =>
              set((o) => {
                o.item = k;
                delete o.default;
              })
            }
          />
        </FField>
      )}
      {usesLabels && <ChoicesField v={v} set={set} />}
      {v.kind === 'custom' && (
        <FField label="Schema">
          <div className="flex gap-1.5">
            <Select
              aria-label="Schema"
              value={v.schema}
              className="h-8"
              onChange={(e) =>
                set((o) => {
                  o.schema = e.target.value;
                  delete o.default;
                })
              }
            >
              <option value="">Choose a schema</option>
              {schemas.map((s: any) => (
                <option key={s.name} value={s.name}>
                  {s.name}
                </option>
              ))}
            </Select>
            <Button size="sm" icon={<Plus size={14} />} onClick={newSchema}>
              New
            </Button>
          </div>
        </FField>
      )}
      <Switch label="Nullable" hint="It can have no value." checked={v.nullable !== false} onChange={(x) => set((o) => (o.nullable = x))} />
      {!tucked && <DefaultField key={`${v.kind}${v.item}${v.schema}`} v={v} def={def} set={set} />}
    </>
  );
}

function ChoicesField({ v, set }: { v: any; set: (fn: (o: any) => void) => void }) {
  const [text, setText] = useState((v.labels || []).join(', '));
  return (
    <FField label="Choices" help="Separated by commas.">
      <Input placeholder="basic, pro" value={text} onChange={(e) => setText(e.target.value)} onBlur={() => set((o) => (o.labels = text.split(',').map((x: string) => x.trim()).filter(Boolean)))} />
    </FField>
  );
}

/** What a variable or a field shows under its name. A list or a map shows its elements; the rest is tucked away. */
function VarBody({ v, def, set, within, newSchema, about, required }: { v: any; def: FlowDef; set: (fn: (o: any) => void) => void; within?: string; newSchema: () => void; about: ReactNode; required: ReactNode }) {
  const [more, setMore] = useState(false);
  const collection = v.kind === 'list' || v.kind === 'map';
  if (!collection)
    return (
      <>
        {about}
        <TypeEditor v={v} def={def} set={set} within={within} newSchema={newSchema} />
        {required}
      </>
    );
  const attention = !(v.description || '').trim() || !!flowTypeProblem(def, v);
  const typeOpts = TYPE_OPTIONS.filter((o) => ['string', 'number', 'label'].includes(o.value));
  return (
    <>
      {v.kind === 'map' && (
        <div className="flex flex-wrap items-center gap-1.5 text-[13px] text-ink-2">
          <TypeSelect
            label="Key type"
            value={v.key || 'string'}
            options={typeOpts.filter((o) => o.value !== 'label')}
            onChange={(k) =>
              set((o) => {
                o.key = k;
                delete o.default;
              })
            }
          />
          <span aria-hidden>→</span>
          <TypeSelect
            label="Value type"
            value={v.value || 'string'}
            options={typeOpts}
            onChange={(k) =>
              set((o) => {
                o.value = k;
                delete o.default;
              })
            }
          />
        </div>
      )}
      <Elements key={`${v.kind}${v.item}${v.key}${v.value}`} v={v} def={def} set={set} />
      <button type="button" aria-expanded={more} onClick={() => setMore((x) => !x)} className="inline-flex items-center gap-1.5 justify-self-start py-1 text-[13px] font-medium text-muted hover:text-ink">
        {more ? <CaretDown size={12} /> : <CaretRight size={12} />}
        More
        {attention && <i className="size-1.5 rounded-full bg-error" title="Something here needs attention" />}
      </button>
      {more && about}
      {more && <TypeEditor v={v} def={def} set={set} within={within} newSchema={newSchema} tucked />}
      {more && required}
    </>
  );
}

const typeChange = (k: string) => (o: any) => {
  o.kind = k;
  delete o.default;
  o.item = o.item || 'string';
  o.key = o.key || 'string';
  o.value = o.value || 'string';
};

export function VariablesPanel({ ctx, openSchemas }: { ctx: FormCtx; openSchemas: () => void }) {
  const def = ctx.def;
  const usedIn = (name: string) => flowAll(def).filter((s) => JSON.stringify({ ...s, name: '', position: null }).match(new RegExp(`(^|[^A-Za-z0-9_])${name}([^A-Za-z0-9_]|$)`))).length;
  return (
    <Panel title="Variables" icon={<span className="font-mono text-sm">{'{}'}</span>} color="#6d28d9" close={ctx.close} locked={ctx.locked}>
      <p className="text-[13px] text-muted">What the call has to find out. VESPER fills them in as the caller mentions them, or from parallel work.</p>
      {def.variables.map((v: any, i: number) => {
        const set = (fn: (o: any) => void) => ctx.change((d) => fn(d.variables[i]));
        return (
          <div key={i} className="grid gap-2 rounded-xl border border-hairline p-2.5" style={{ borderLeft: `3px solid ${FLOW_TYPES[v.kind]?.color}` }}>
            <div className="flex items-center gap-1.5">
              <div className="min-w-0 flex-1">
                <EditName value={v.name} label="Variable name" placeholder="name" onChange={(to) => ctx.change((d) => (flowRenameVar(d, d.variables[i].name, to), (d.variables[i].name = to)))} />
              </div>
              <TypeSelect label="Type" value={v.kind} options={TYPE_OPTIONS} onChange={(k) => set(typeChange(k))} />
              <IconButton
                size="sm"
                label={`Delete ${v.name || 'this variable'}`}
                icon={<Trash size={14} />}
                onClick={() => {
                  const c = v.name && usedIn(v.name);
                  if (c) return notify(`${v.name} is used in ${c} ${c === 1 ? 'place' : 'places'}. Remove ${c === 1 ? 'it' : 'them'} first`);
                  ctx.change((d) => d.variables.splice(i, 1));
                }}
              />
            </div>
            <VarBody
              v={v}
              def={def}
              set={set}
              newSchema={() => {
                ctx.change((d) => {
                  d.variables[i].schema = flowNewSchema(d);
                  delete d.variables[i].default;
                });
                openSchemas();
              }}
              about={<Textarea key="about" rows={2} aria-label={`What ${v.name} means`} placeholder="What it means: VESPER goes by this" value={v.description} onChange={(e) => set((o) => (o.description = e.target.value))} />}
              required={flowComputed(def, v.name) ? <small key="req" className="text-xs text-muted">Written by parallel work.</small> : <Switch key="req" label="Required" hint="If the caller refuses, VESPER warns once, then the call fails." checked={!!v.required} onChange={(x) => set((o) => (o.required = x))} />}
            />
          </div>
        );
      })}
      <Button size="sm" className="justify-self-start" icon={<Plus size={14} />} onClick={() => ctx.change((d) => d.variables.push(flowBlankVar()))}>
        Add a variable
      </Button>
    </Panel>
  );
}

export function SchemasPanel({ ctx }: { ctx: FormCtx }) {
  const def = ctx.def;
  const schemas: any[] = def.schemas || [];
  const uses = (d: FlowDef, name: string) => [...d.variables, ...d.schemas.flatMap((s: any) => s.fields)].filter((v: any) => v.kind === 'custom' && v.schema === name);
  return (
    <Panel title="Schemas" icon={<span className="font-mono text-sm">{'[ ]'}</span>} color={FLOW_TYPES.custom.color} close={ctx.close} locked={ctx.locked}>
      <p className="text-[13px] text-muted">Named structures for custom variables. A field can be a list, or another schema.</p>
      {schemas.map((s, i) => (
        <div key={i} className="grid gap-2 rounded-xl border border-hairline p-2.5">
          <div className="flex items-center gap-1.5">
            <div className="min-w-0 flex-1">
              <EditName
                value={s.name}
                label="Schema name"
                placeholder="schema name"
                onChange={(to) =>
                  ctx.change((d) => {
                    uses(d, d.schemas[i].name).forEach((v: any) => (v.schema = to));
                    d.schemas[i].name = to;
                  })
                }
              />
            </div>
            <IconButton
              size="sm"
              label={`Delete ${s.name}`}
              icon={<Trash size={14} />}
              onClick={() => {
                const n = uses(def, s.name).length;
                if (n) return notify(`${s.name} is used by ${n} ${n === 1 ? 'variable' : 'variables'}. Change ${n === 1 ? 'it' : 'them'} first`);
                ctx.change((d) => d.schemas.splice(i, 1));
              }}
            />
          </div>
          <div className="grid gap-2.5 border-l-2 border-hairline pl-2.5">
            {s.fields.map((f: any, j: number) => {
              const set = (fn: (o: any) => void) => ctx.change((d) => fn(d.schemas[i].fields[j]));
              return (
                <div key={j} className="grid gap-2 rounded-xl border border-hairline p-2.5">
                  <div className="flex items-center gap-1.5">
                    <div className="min-w-0 flex-1">
                      <EditName value={f.name} label="Field name" placeholder="field name" onChange={(to) => set((o) => (o.name = to))} />
                    </div>
                    <TypeSelect label="Type" value={f.kind} options={TYPE_OPTIONS} onChange={(k) => set(typeChange(k))} />
                    <IconButton size="sm" label={`Delete ${f.name || 'this field'}`} icon={<Trash size={14} />} onClick={() => ctx.change((d) => d.schemas[i].fields.splice(j, 1))} />
                  </div>
                  <VarBody
                    v={f}
                    def={def}
                    set={set}
                    within={s.name}
                    newSchema={() =>
                      ctx.change((d) => {
                        d.schemas[i].fields[j].schema = flowNewSchema(d);
                        delete d.schemas[i].fields[j].default;
                      })
                    }
                    about={<Textarea key="about" rows={1} aria-label={`What ${f.name} means`} placeholder="What it means" value={f.description} onChange={(e) => set((o) => (o.description = e.target.value))} />}
                    required={<Switch key="req" label="Required" hint="A value of this schema must have it." checked={!!f.required} onChange={(x) => set((o) => (o.required = x))} />}
                  />
                </div>
              );
            })}
            <Button size="sm" className="justify-self-start" icon={<Plus size={14} />} onClick={() => ctx.change((d) => d.schemas[i].fields.push(flowBlankVar()))}>
              Add a field
            </Button>
          </div>
        </div>
      ))}
      <Button size="sm" className="justify-self-start" icon={<Plus size={14} />} onClick={() => ctx.change((d) => void flowNewSchema(d))}>
        New schema
      </Button>
    </Panel>
  );
}
