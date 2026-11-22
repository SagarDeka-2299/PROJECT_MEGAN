// The flows as tiles: an open conversation, the built-in example, and yours,
// each with a glimpse of its steps and whether calls follow it (classic FlowGrid).

import { ChatsCircle, LockSimple, PhoneCall, Plus } from '@phosphor-icons/react';
import { cn } from '../../components/ui';
import { UseButton } from './FlowEditor';
import { Glyph } from './icons';
import { clone, flowAll, flowColor, flowGlyph, flowKind, flowProblems, flowTidy, type FlowDef, type ToolLike } from './model';

function Chain({ def }: { def: FlowDef }) {
  const steps = flowAll(flowTidy(clone(def)))
    .filter((s) => s.name !== 'off_topic' && s.name !== 'on_failure')
    .sort((a, b) => a.position[0] - b.position[0] || a.position[1] - b.position[1]);
  const shown = steps.slice(0, steps.length > 5 ? 4 : 5);
  return (
    <div className="relative flex gap-3" aria-hidden>
      <span className="absolute inset-x-4 top-[15px] border-t-[3px] border-dotted border-hairline-strong" />
      {shown.map((s, i) => (
        <i key={i} className={cn('relative grid size-8 place-items-center text-white not-italic shadow-[0_0_0_3px_var(--surface)]', flowKind(s) === 'branch' ? 'rotate-45 scale-[0.85] rounded-lg' : flowKind(s) === 'fork' || flowKind(s) === 'gather' ? 'rounded-[10px]' : 'rounded-full')} style={{ background: flowColor(s) }}>
          <span className={flowKind(s) === 'branch' ? '-rotate-45' : undefined}>
            <Glyph name={flowGlyph(s)} size={16} />
          </span>
        </i>
      ))}
      {steps.length > 5 && <i className="relative grid size-8 place-items-center rounded-full bg-surface-2 text-xs font-semibold not-italic text-body shadow-[0_0_0_3px_var(--surface)]">{`+${steps.length - 4}`}</i>}
    </div>
  );
}

const about = (def: FlowDef) => {
  const n = flowAll(def).length;
  const v = (def.variables || []).length;
  return `${n} ${n === 1 ? 'step' : 'steps'} · ${v} ${v === 1 ? 'variable' : 'variables'}`;
};

export interface FlowGridProps {
  example: FlowDef | null;
  flows: FlowDef[];
  /** Saved flow names (only a saved, ready flow can be used for calls). */
  saved: string[];
  tools: ToolLike[];
  pick: string;
  onOpen: (name: string | null) => void;
  onNew: () => void;
  onUse: (name: string) => void;
}

export default function FlowGrid({ example, flows, saved, tools, pick, onOpen, onNew, onUse }: FlowGridProps) {
  const tile = (f: FlowDef, open: string | null, locked: boolean) => {
    const problems = flowProblems(clone(f), tools).length;
    return (
      <article key={open ?? 'example'} className={cn('flex min-w-0 flex-col overflow-hidden rounded-2xl border bg-surface transition-colors', pick === f.name ? 'border-accent shadow-[0_0_0_1px_var(--accent)]' : 'border-hairline')}>
        <button type="button" aria-label={`Open ${f.name}`} onClick={() => onOpen(open)} className="flex flex-1 flex-col items-start gap-1 p-4 pb-3 text-left hover:bg-canvas-soft">
          <Chain def={f} />
          <b className="mt-3 flex max-w-full items-center gap-1.5 text-sm font-semibold text-ink">
            {locked && <LockSimple size={14} className="shrink-0 text-muted" aria-label="Built in" />}
            <span className="truncate">{f.name}</span>
          </b>
          <small className="text-[13px] text-muted">{about(f)}</small>
        </button>
        <div className="flex px-4 pb-3.5">
          <UseButton inUse={pick === f.name} saved={saved.includes(f.name)} problems={problems} onUse={() => onUse(f.name)} />
        </div>
      </article>
    );
  };
  return (
    <div className="grid gap-4">
      <div className="grid grid-cols-[repeat(auto-fill,minmax(250px,1fr))] gap-3.5">
        <article className={cn('flex min-w-0 flex-col overflow-hidden rounded-2xl border bg-surface', !pick ? 'border-accent shadow-[0_0_0_1px_var(--accent)]' : 'border-hairline')}>
          <div className="flex flex-1 flex-col items-start gap-1 p-4 pb-3">
            <i className="grid size-8 place-items-center rounded-full bg-voice-agent text-white not-italic" aria-hidden>
              <ChatsCircle size={16} weight="fill" />
            </i>
            <b className="mt-3 text-sm font-semibold text-ink">Open conversation</b>
            <small className="text-[13px] text-muted">No flow. VESPER just talks.</small>
          </div>
          <div className="flex px-4 pb-3.5">
            {pick ? (
              <button type="button" onClick={() => onUse('')} className="inline-flex h-8 items-center gap-1.5 rounded-full border border-hairline-strong px-3 text-[12.5px] font-medium text-ink-2 hover:bg-surface-2">
                <PhoneCall size={14} />
                Use for calls
              </button>
            ) : (
              <UseButton inUse saved onUse={() => {}} />
            )}
          </div>
        </article>
        {example && tile(example, null, true)}
        {flows.map((f) => tile(f, f.name, false))}
        <button type="button" onClick={onNew} className="grid min-h-40 place-items-center rounded-2xl border border-dashed border-hairline-strong text-[13px] font-medium text-muted hover:bg-surface hover:text-ink">
          <span className="grid justify-items-center gap-2">
            <Plus size={20} />
            New flow
          </span>
        </button>
      </div>
    </div>
  );
}
