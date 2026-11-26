// The voices the agents speak with: each playable, and each with its own
// fillers, repairs and nudges besides the account's, which every voice says
// (classic drawAgentVoices, voicePhrasesHtml, vphrAdd). Saved with the save bar.

import { CaretDown, LockSimple, Play, Plus, SpeakerHigh, X } from '@phosphor-icons/react';
import { useState } from 'react';
import { Button, Card, CardBody, IconButton, Input, Spinner, cn } from '../../../components/ui';
import { hearVoice, useHearing } from '../checks';
import { draft, useSettings } from '../draft';
import { modelName, secretTitle } from '../models';
import { CardHeader } from '../parts';
import { ownPhrases, voicesInUse, type PhraseKind, type VoiceUse } from '../providers';

const PHRASES: [PhraseKind, string, string, string][] = [
  ['fillers', 'Fillers', 'while the caller pauses', 'e.g. Go on'],
  ['repairs', 'Repairs', 'when the words made no sense', 'e.g. Sorry, say that again?'],
  ['nudges', 'Nudges', 'when the caller goes quiet mid-turn', 'e.g. Still there?'],
];

/** The agents' voices card. */
export function AgentVoices() {
  const { base, cfg } = useSettings();
  const [open, setOpen] = useState<string | null>(null);
  const voices = voicesInUse(base, cfg);
  return (
    <Card>
      <CardHeader icon={<SpeakerHigh size={16} />} title="Your agents’ voices" subtitle="The voices your agents speak with. Open one for the phrases only it says." />
      <CardBody>
        {voices.length ? (
          <ul className="grid gap-1.5">
            {voices.map((v) => {
              const k = `${v.provider}|${v.model}|${v.voice}`;
              return <VoiceRow key={k} v={v} open={open === k} onToggle={() => setOpen((o) => (o === k ? null : k))} />;
            })}
          </ul>
        ) : (
          <p className="text-[13px] text-muted">No agent has a voice yet.</p>
        )}
      </CardBody>
    </Card>
  );
}

function VoiceRow({ v, open, onToggle }: { v: VoiceUse; open: boolean; onToggle: () => void }) {
  const { base, cfg } = useSettings();
  const hearing = useHearing();
  const [error, setError] = useState<string | null>(null);
  const info = cfg.voice_info?.[`${v.provider}|${v.voice}`];
  const name = info?.name || v.voice;
  const hear = async (text = '') => {
    setError(null);
    const e = await hearVoice(v.provider, v.model, v.voice, text);
    if (e) setError(e);
  };
  return (
    <li className="rounded-xl border border-hairline">
      <div className="flex items-center gap-1 pr-1">
        <button type="button" aria-expanded={open} onClick={onToggle} className="flex min-w-0 flex-1 items-center gap-3 rounded-xl px-2.5 py-2 text-left hover:bg-surface-2">
          <span className="grid size-8 shrink-0 place-items-center rounded-full bg-[color-mix(in_srgb,var(--voice-agent)_14%,var(--surface))] text-[13px] font-semibold text-voice-agent" aria-hidden>
            {name.charAt(0).toUpperCase()}
          </span>
          <span className="min-w-0 flex-1">
            <b className="block truncate text-[13px] font-medium text-ink">{name}</b>
            <small className="block truncate text-xs text-muted">{[modelName(base, cfg, 'tts', v.provider, v.model), secretTitle(v.provider), info?.gender, info?.accent].filter(Boolean).join(' · ')}</small>
          </span>
          <span className="hidden max-w-[30%] truncate text-xs text-muted sm:block">{v.agents.join(', ')}</span>
          <CaretDown size={14} className={cn('shrink-0 text-muted transition-transform', open && 'rotate-180')} aria-hidden />
        </button>
        <IconButton size="sm" label={`Play ${name}`} icon={hearing === `${v.provider}|${v.model}|${v.voice}` ? <Spinner size={12} /> : <Play size={14} />} onClick={() => hear()} />
      </div>
      {error && (
        <p className="px-3 pb-2 text-xs text-error" role="alert">
          {error}
        </p>
      )}
      {open && (
        <div className="grid gap-3 border-t border-hairline p-3">
          <p className="text-xs text-muted sm:hidden">{`Used by ${v.agents.join(', ')}`}</p>
          {PHRASES.map(([kind, title, when, placeholder]) => (
            <Phrases key={kind} v={v} kind={kind} title={title} when={when} placeholder={placeholder} onHear={hear} />
          ))}
        </div>
      )}
    </li>
  );
}

/** The account's phrases (locked: every voice says them), then this voice's own (removable), each playable in this voice. */
function Phrases({ v, kind, title, when, placeholder, onHear }: { v: VoiceUse; kind: PhraseKind; title: string; when: string; placeholder: string; onHear: (text: string) => void }) {
  const { cfg } = useSettings();
  const hearing = useHearing();
  const [text, setText] = useState('');
  const shared: string[] = cfg.judge?.[kind] || [];
  const own: string[] = (cfg.voice_info?.[`${v.provider}|${v.voice}`]?.[kind] || []).filter((x: string) => !shared.includes(x));
  const add = () => {
    const t = text.trim();
    if (!t) return;
    draft.edit((c) => {
      const l = ownPhrases(c, v.provider, v.voice, kind);
      if (!l.includes(t) && !shared.includes(t)) l.push(t);
    });
    setText('');
  };
  const remove = (t: string) =>
    draft.edit((c) => {
      const l = ownPhrases(c, v.provider, v.voice, kind);
      const i = l.indexOf(t);
      if (i >= 0) l.splice(i, 1);
    });
  const chip = (t: string, locked: boolean) => (
    <li key={`${locked ? 's' : 'o'}${t}`} className="inline-flex h-7 max-w-full items-center gap-0.5 rounded-full bg-surface-2 pl-1 pr-1 text-[13px] text-ink-2">
      <button type="button" aria-label={`Hear ${t}`} onClick={() => onHear(t)} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink">
        {hearing === `${v.provider}|${v.model}|${v.voice}|${t}` ? <Spinner size={10} /> : <Play size={11} weight="fill" />}
      </button>
      <span className="truncate px-1">{t}</span>
      {locked ? (
        <span className="grid size-5 place-items-center text-muted-soft" title="From the account: every voice says it">
          <LockSimple size={11} aria-label="Every voice says it" />
        </span>
      ) : (
        <button type="button" aria-label={`Remove ${t}`} onClick={() => remove(t)} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink">
          <X size={12} />
        </button>
      )}
    </li>
  );
  return (
    <div className="grid gap-1.5">
      <span className="text-[13px] font-medium text-ink-2">
        {title} <span className="font-normal text-muted">· {when}</span>
      </span>
      <ul className="flex flex-wrap gap-1.5" aria-label={`${title} in this voice`}>
        {shared.map((t) => chip(t, true))}
        {own.map((t) => chip(t, false))}
        {!shared.length && !own.length && <li className="text-xs text-muted">None yet.</li>}
      </ul>
      <form
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <Input aria-label={`New ${title.toLowerCase().slice(0, -1)}`} placeholder={placeholder} maxLength={60} value={text} onChange={(e) => setText(e.target.value)} className="h-8" />
        <Button type="submit" size="sm" icon={<Plus size={14} />} disabled={!text.trim()}>
          Add
        </Button>
      </form>
    </div>
  );
}
