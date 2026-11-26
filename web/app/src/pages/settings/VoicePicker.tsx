// Choosing a voice from a provider's own list: searchable, by language (the
// call's first), each one playable (classic voiceOpen, voiceDraw, voiceRows,
// voiceLang).

import { Check, CheckCircle, MagnifyingGlass, Play } from '@phosphor-icons/react';
import { useMemo, useState } from 'react';
import { Button, Dialog, IconButton, Input, Select, Spinner, cn } from '../../components/ui';
import { hearVoice, useHearing } from './checks';
import { useSettings } from './draft';
import { secretTitle } from './models';
import { useVoiceList, voiceLanguage, type ListedVoice } from './providers';

const SHOWN = 150;

/** Rows matching the search and the language. */
export function voiceMatches(voices: ListedVoice[], find: string, lang: string): ListedVoice[] {
  const q = find.trim().toLowerCase();
  return voices.filter((x) => (!lang || x.language === lang) && (!q || `${x.name} ${x.id} ${x.about} ${x.accent} ${x.gender}`.toLowerCase().includes(q)));
}

const same = (a?: string, b?: string) => !!a && !!b && a.toLowerCase() === b.toLowerCase();

/** A dialog to pick one of `provider`'s voices for `model`; `onPick` gets its ID and what the list says of it. */
export function VoicePicker({ provider, model, current = '', onPick, onClose }: { provider: string; model: string; current?: string; onPick: (voice: string, info?: ListedVoice) => void; onClose: () => void }) {
  const { cfg } = useSettings();
  const [list, retry] = useVoiceList(provider);
  const [find, setFind] = useState('');
  const [lang, setLang] = useState<string | null>(null);
  const [chosen, setChosen] = useState(current);
  const [error, setError] = useState<string | null>(null);
  const hearing = useHearing();
  const voices = useMemo(() => list?.items || [], [list]);
  const language = lang ?? voiceLanguage(voices, cfg?.stt?.language || '');
  const langs = useMemo(() => [...new Set(voices.map((x) => x.language).filter(Boolean))].sort(), [voices]);
  const rows = voiceMatches(voices, find, language);
  const cur = voices.find((x) => same(x.id, chosen));
  const hear = async (id: string) => {
    setError(null);
    const e = await hearVoice(provider, model, id);
    if (e) setError(e);
  };
  return (
    <Dialog
      open
      wide
      onClose={onClose}
      title="Choose a voice"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            icon={<Check size={14} />}
            disabled={!chosen}
            onClick={() => {
              onPick(cur?.id || chosen, cur);
              onClose();
            }}
          >
            {chosen ? `Use ${cur?.name || chosen}` : 'Pick a voice'}
          </Button>
        </>
      }
    >
      <div className="grid gap-3">
        <p className="text-xs text-muted">{`For ${model} · ${secretTitle(provider)}${list?.items ? ` · ${voices.length} voices` : ''}. Play one to hear it.`}</p>
        <div className="grid gap-2 sm:grid-cols-[1fr_200px]">
          <label className="relative">
            <span className="sr-only">Find a voice</span>
            <MagnifyingGlass size={14} className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted" aria-hidden />
            <Input value={find} onChange={(e) => setFind(e.target.value)} placeholder="A name, an accent, warm, calm…" className="pl-8" />
          </label>
          <Select aria-label="Language" value={language} onChange={(e) => setLang(e.target.value)}>
            <option value="">All languages</option>
            {langs.map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
          </Select>
        </div>
        <div role="radiogroup" aria-label="Voices" className="grid max-h-80 gap-0.5 overflow-y-auto rounded-xl border border-hairline p-1">
          {!list || list.loading ? (
            <p className="flex items-center gap-2 p-3 text-xs text-muted">
              <Spinner size={12} /> Loading its voices…
            </p>
          ) : list.error ? (
            <p className="flex flex-wrap items-center gap-2 p-3 text-xs text-error">
              {list.error}
              <Button size="sm" variant="ghost" onClick={retry}>
                Try again
              </Button>
            </p>
          ) : !rows.length ? (
            <p className="p-3 text-xs text-muted">No voice matches.</p>
          ) : (
            rows.slice(0, SHOWN).map((x) => {
              const on = same(x.id, chosen);
              return (
                <div key={x.id} className="flex items-center gap-1">
                  <button type="button" role="radio" aria-checked={on} onClick={() => setChosen(x.id)} className={cn('flex min-w-0 flex-1 items-center gap-2 rounded-lg px-2.5 py-1.5 text-left', on ? 'bg-accent-soft' : 'hover:bg-surface-2')}>
                    <span className="min-w-0 flex-1">
                      <b className="block truncate text-[13px] font-medium text-ink">{x.name || x.id}</b>
                      <small className="block truncate text-xs text-muted">{[x.gender, x.accent, x.language].filter(Boolean).join(' · ') || x.id}</small>
                      {x.about && <small className="block truncate text-xs text-muted">{x.about}</small>}
                    </span>
                    {on && <CheckCircle size={16} weight="fill" className="shrink-0 text-accent" aria-hidden />}
                  </button>
                  <IconButton size="sm" label={`Play ${x.name || x.id}`} icon={hearing === `${provider}|${model}|${x.id}` ? <Spinner size={12} /> : <Play size={14} />} onClick={() => hear(x.id)} />
                </div>
              );
            })
          )}
          {rows.length > SHOWN && <p className="p-2 text-xs text-muted">{`${rows.length - SHOWN} more: search to narrow.`}</p>}
        </div>
        {error && (
          <p className="text-[13px] text-error" role="alert">
            {error}
          </p>
        )}
      </div>
    </Dialog>
  );
}
