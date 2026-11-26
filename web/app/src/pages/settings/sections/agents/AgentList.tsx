// The agents as cards: each one's model, voice, flow and tools, and the one
// calls talk to (classic agentList).

import { Brain, FlowArrow, Plus, SpeakerHigh } from '@phosphor-icons/react';
import { Badge } from '../../../../components/ui';
import { modelName } from '../../models';
import { agentRules, voiceName, type Agent } from './model';
import { useSettings } from '../../draft';

/** The grid of agents, with a card to make a new one. */
export function AgentList({ agents, picked, onOpen, onNew }: { agents: Agent[]; picked: string; onOpen: (id: string) => void; onNew: () => void }) {
  return (
    <ul className="grid grid-cols-[repeat(auto-fill,minmax(240px,1fr))] gap-3.5" aria-label="Agents">
      {agents.map((a) => (
        <li key={a.id} className="min-w-0">
          <AgentCard a={a} picked={picked === a.id} onOpen={() => onOpen(a.id)} />
        </li>
      ))}
      <li className="min-w-0">
        <button type="button" onClick={onNew} className="grid size-full min-h-40 place-items-center rounded-2xl border border-dashed border-hairline-strong p-4 text-center text-muted hover:bg-surface hover:text-ink">
          <span className="grid justify-items-center gap-1.5">
            <Plus size={20} />
            <b className="text-[13px] font-medium">New agent</b>
            <small className="text-xs">Its own prompts, models, flow and tools</small>
          </span>
        </button>
      </li>
    </ul>
  );
}

function AgentCard({ a, picked, onOpen }: { a: Agent; picked: boolean; onOpen: () => void }) {
  const { base, cfg } = useSettings();
  const llm = agentRules(base, a, 'llm')[0];
  const tts = agentRules(base, a, 'tts')[0];
  const line = 'flex min-w-0 items-center gap-1.5 text-xs text-muted [&>span]:truncate';
  return (
    <button type="button" onClick={onOpen} aria-label={`Open ${a.name || 'agent'}`} className={`flex size-full min-w-0 flex-col items-start gap-1.5 rounded-2xl border bg-surface p-4 text-left hover:bg-canvas-soft ${picked ? 'border-accent shadow-[0_0_0_1px_var(--accent)]' : 'border-hairline'}`}>
      <span className="grid size-9 place-items-center rounded-full bg-accent-soft text-sm font-semibold text-accent" aria-hidden>
        {(a.name || '?').trim().charAt(0).toUpperCase() || '?'}
      </span>
      <b className="mt-1 max-w-full truncate text-sm font-semibold text-ink">{a.name || 'No name yet'}</b>
      <small className={line}>
        <Brain size={14} className="shrink-0" aria-hidden />
        <span>{llm ? modelName(base, cfg, 'llm', llm.provider, llm.model) : '—'}</span>
      </small>
      <small className={line}>
        <SpeakerHigh size={14} className="shrink-0" aria-hidden />
        <span>{tts ? `${modelName(base, cfg, 'tts', tts.provider, tts.model)}${tts.voice ? ` · ${voiceName(cfg, tts.provider, tts.voice)}` : ''}` : '—'}</span>
      </small>
      <small className={line}>
        <FlowArrow size={14} className="shrink-0" aria-hidden />
        <span>{`${a.flow || 'Open conversation'} · ${a.tools.length} ${a.tools.length === 1 ? 'tool' : 'tools'}`}</span>
      </small>
      {picked && (
        <Badge tone="accent" className="mt-1">
          Calls talk to this one
        </Badge>
      )}
    </button>
  );
}
