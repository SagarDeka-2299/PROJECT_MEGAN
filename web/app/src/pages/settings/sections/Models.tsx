// Models & secrets: the account's pick for each task (what an agent without
// rules of its own runs on: one click, saved at once) with its fallbacks, each
// on a provider and one of its keys; then the providers themselves: keys,
// connection, models and voices (classic modelsForm, provPane, rulesHtml).

import { ArrowDown, ArrowUp, CheckCircle, Cpu, Plus, Trash, X } from '@phosphor-icons/react';
import { useState } from 'react';
import { Card, CardBody, IconButton, Select, Switch, cn } from '../../../components/ui';
import { connection } from '../../../lib/connection';
import { draft, getPath, useSettings } from '../draft';
import { KINDS, MODEL_TYPES, modelNote, modelUse, modelsOf, providerOf, secretTitle, type ModelKind, type ModelRow } from '../models';
import { CardHeader, SectionHead } from '../parts';
import { modelUsers, modelVoices, saveProvider, voiceName } from '../providers';
import { Logo, Providers, type ProviderFocus } from './Providers';

export default function ModelsSection() {
  const [focus, setFocus] = useState<ProviderFocus | null>(null);
  const { base, cfg } = useSettings();
  const addTo = (kind: ModelKind) => {
    const now = cfg[kind]?.provider;
    const provider = providerOf(base, now)?.serves?.includes(kind) ? now : 'openrouter';
    setFocus((f) => ({ provider, kind, n: (f?.n ?? 0) + 1 }));
  };
  return (
    <>
      <SectionHead title="Models & secrets">
        Which model does each task when an agent has no pick of its own. Click a model to use it from the next call (saved at once). Add models and keys under Providers.
      </SectionHead>
      <div className="grid gap-4 xl:grid-cols-2">
        {KINDS.map((k) => (
          <KindCard key={k} kind={k} onAdd={() => addTo(k)} />
        ))}
      </div>
      <div className="mt-4">
        <Providers focus={focus} />
      </div>
    </>
  );
}

function KindCard({ kind, onAdd }: { kind: ModelKind; onAdd: () => void }) {
  const { base, cfg } = useSettings();
  const t = MODEL_TYPES[kind];
  const cur = cfg[kind];
  const list = modelsOf(base, cfg, kind);
  const ready = (p: string) => !!providerOf(base, p)?.ready;
  const pick = (m: ModelRow) => {
    let next: any = null;
    draft.edit((c) => {
      modelUse(base, c, kind, m.provider, m.id, m.voice || modelVoices(base, c, m.provider, m.id)[0]);
      next = c[kind];
    });
    if (next && draft.saveNow({ [kind]: next })) connection.notify(`Now using ${m.name || m.id} from the next call`, 'success');
  };
  const switchable = kind === 'judge' || kind === 'cache';
  return (
    <Card>
      <CardHeader icon={<Cpu size={16} />} title={t.title} subtitle={t.about} actions={<IconButton size="sm" label={`Add a ${t.title} model`} icon={<Plus size={14} />} onClick={onAdd} />} />
      <CardBody className="grid gap-3">
        {switchable && (
          <Switch
            checked={!!cur.enabled}
            onChange={(v) => draft.setAt(`${kind}.enabled`, v)}
            label={kind === 'judge' ? 'Use System 1' : 'Use the semantic cache'}
            hint={kind === 'judge' ? 'Off: only the silence timer ends a turn, and VESPER says no fillers.' : 'Off: prepared answers are not looked up.'}
          />
        )}
        <div role="radiogroup" aria-label={t.title} className="grid gap-1">
          {list.map((m) => {
            const on = cur.provider === m.provider && cur.model === m.id;
            const ok = ready(m.provider);
            return (
              <div key={`${m.provider}|${m.id}`} className="flex items-center gap-1">
                <button
                  type="button"
                  role="radio"
                  aria-checked={on}
                  disabled={!ok}
                  onClick={() => !on && pick(m)}
                  className={cn('flex min-w-0 flex-1 items-center gap-3 rounded-xl border px-2.5 py-2 text-left transition-colors', on ? 'border-accent bg-accent-soft' : 'border-transparent hover:bg-surface-2', !ok && 'opacity-60')}
                >
                  <Logo name={m.provider} />
                  <span className="min-w-0 flex-1">
                    <b className="block truncate text-[13px] font-medium text-ink">{m.name || m.id}</b>
                    <small className="block truncate text-xs text-muted">{ok ? modelNote(kind, m) : `Add a key for ${secretTitle(m.provider)} under Providers`}</small>
                  </span>
                  {on && <CheckCircle size={18} weight="fill" className="shrink-0 text-accent" aria-hidden />}
                </button>
                {m.added && !on && !modelUsers(cfg, m.provider, kind, m.id).length && (
                  <IconButton
                    size="sm"
                    label={`Remove ${m.name || m.id}`}
                    icon={<Trash size={14} />}
                    onClick={() => saveProvider(m.provider, { models: (providerOf(base, m.provider)?.models || []).filter((x: any) => x.kind !== kind || x.id !== m.id) })}
                  />
                )}
              </div>
            );
          })}
        </div>
        {t.fallbacks && <Fallbacks path={kind} kind={kind} list={list.filter((m) => ready(m.provider))} />}
        {kind === 'judge' && <Sounds list={list.filter((m) => ready(m.provider))} />}
      </CardBody>
    </Card>
  );
}

/** System 1 hearing a sound over VESPER (is it a filler?): a model by ear, or the bank's own sound match. */
function Sounds({ list }: { list: ModelRow[] }) {
  const { cfg } = useSettings();
  const f = cfg.fillers;
  if (!f) return null;
  const at = list.findIndex((m) => m.provider === f.provider && m.id === f.model);
  return (
    <div className="grid gap-1.5 border-t border-hairline pt-3">
      <label htmlFor="s1-sound" className="text-[13px] font-medium text-ink-2">
        Hearing sounds
      </label>
      <p className="-mt-1 text-xs text-muted">Which model decides a sound over VESPER is a filler. Saved with the save bar.</p>
      <Select
        id="s1-sound"
        value={f.model ? (at >= 0 ? String(at) : 'other') : ''}
        onChange={(e) =>
          draft.edit((c) => {
            const m = list[+e.target.value];
            if (e.target.value === '') Object.assign(c.fillers, { provider: '', model: '', fallbacks: [] });
            else if (m) Object.assign(c.fillers, { provider: m.provider, model: m.id });
          })
        }
      >
        <option value="">The sound match (no model)</option>
        {list.map((m, i) => (
          <option key={`${m.provider}|${m.id}`} value={i}>{`${m.name || m.id} · ${secretTitle(m.provider)}`}</option>
        ))}
        {f.model && at < 0 && <option value="other">{`${f.model} · ${secretTitle(f.provider)}`}</option>}
      </Select>
      {f.model && <Fallbacks path="fillers" kind="judge" list={list} />}
    </div>
  );
}

/** Tried in order when the route at `path` fails; each on a provider, one of its keys and (speech) a voice. */
function Fallbacks({ path, kind, list }: { path: string; kind: ModelKind; list: ModelRow[] }) {
  const { base, cfg } = useSettings();
  const cur = getPath(cfg, path);
  const fbs: any[] = cur.fallbacks || [];
  const free = list.filter((m) => !(m.provider === cur.provider && m.id === cur.model) && !fbs.some((f) => f.provider === m.provider && f.model === m.id));
  const edit = (fn: (l: any[]) => void) => draft.edit((c) => fn((getPath(c, path).fallbacks ||= [])));
  const move = (i: number, d: number) => edit((l) => ([l[i], l[i + d]] = [l[i + d], l[i]]));
  return (
    <div className="grid gap-1.5 border-t border-hairline pt-3">
      <span className="text-[13px] font-medium text-ink-2">Fallbacks</span>
      <p className="-mt-1 text-xs text-muted">Tried in this order when the one in use fails. Saved with the save bar.</p>
      <ol className="grid gap-1.5" aria-label={`${MODEL_TYPES[kind].title} fallbacks`}>
        {fbs.map((f, i) => {
          const keys: string[] = providerOf(base, f.provider)?.keys || [];
          const voices = kind === 'tts' ? modelVoices(base, cfg, f.provider, f.model) : [];
          const title = list.find((m) => m.provider === f.provider && m.id === f.model)?.name || f.model;
          return (
            <li key={`${f.provider}|${f.model}|${i}`} className="grid gap-1.5 rounded-lg bg-surface-2 py-1 pl-2.5 pr-1 text-[13px]">
              <div className="flex items-center gap-1">
                <span className="w-5 text-xs text-muted tabular">{i + 1}.</span>
                <span className="min-w-0 flex-1 truncate">
                  {title} <span className="text-muted">· {secretTitle(f.provider)}</span>
                </span>
                <IconButton size="sm" label="Move up" icon={<ArrowUp size={14} />} disabled={i === 0} onClick={() => move(i, -1)} />
                <IconButton size="sm" label="Move down" icon={<ArrowDown size={14} />} disabled={i === fbs.length - 1} onClick={() => move(i, 1)} />
                <IconButton size="sm" label={`Remove fallback ${title}`} icon={<X size={14} />} onClick={() => edit((l) => l.splice(i, 1))} />
              </div>
              {(keys.length > 0 || voices.length > 0) && (
                <div className="flex flex-wrap gap-1.5 pb-1 pl-6 pr-1">
                  {keys.length > 0 && (
                    <Select aria-label={`Key for fallback ${i + 1}`} value={f.key || ''} onChange={(e) => edit((l) => (l[i].key = e.target.value))} className="h-8 w-auto min-w-0 max-w-full">
                      <option value="">Main key</option>
                      {keys.map((k) => (
                        <option key={k} value={k}>{`${k} key`}</option>
                      ))}
                    </Select>
                  )}
                  {voices.length > 0 && (
                    <Select aria-label={`Voice for fallback ${i + 1}`} value={f.voice || ''} onChange={(e) => edit((l) => (l[i].voice = e.target.value))} className="h-8 w-auto min-w-0 max-w-full">
                      <option value="">The main voice</option>
                      {[...voices, ...(f.voice && !voices.includes(f.voice) ? [f.voice] : [])].map((v) => (
                        <option key={v} value={v}>
                          {voiceName(cfg, f.provider, v)}
                        </option>
                      ))}
                    </Select>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ol>
      {free.length > 0 ? (
        <Select
          aria-label={`Add a ${MODEL_TYPES[kind].title} fallback`}
          value=""
          onChange={(e) => {
            const m = free[+e.target.value];
            if (m) edit((l) => l.push({ provider: m.provider, model: m.id, voice: kind === 'tts' ? m.voice || modelVoices(base, cfg, m.provider, m.id)[0] || '' : '' }));
          }}
        >
          <option value="">Add a fallback…</option>
          {free.map((m, i) => (
            <option key={`${m.provider}|${m.id}`} value={i}>{`${m.name || m.id} · ${secretTitle(m.provider)}`}</option>
          ))}
        </Select>
      ) : (
        !fbs.length && <p className="text-xs text-muted">Add another model (with its key) to have one to fall back on.</p>
      )}
    </div>
  );
}
