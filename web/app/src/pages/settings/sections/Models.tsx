// Models & secrets: one list per task, one click to use a model (saved at
// once), fallbacks, adding models from OpenRouter's public list after a real
// check, and the provider secrets (classic modelsForm, modelAdd*, secretsCard,
// secretAddDraw, secretsSave, onChecked).

import { ArrowDown, ArrowUp, CheckCircle, Cpu, LockSimple, MagnifyingGlass, Play, Plus, Trash, X } from '@phosphor-icons/react';
import { useEffect, useMemo, useState } from 'react';
import { Badge, Button, Card, CardBody, Dialog, Field, IconButton, Input, Select, Spinner, Switch, cn } from '../../../components/ui';
import { connection } from '../../../lib/connection';
import { checkModel, hearVoice, useHearing } from '../checks';
import { draft, editProvider, useSettings } from '../draft';
import { KINDS, MODEL_BUILT_IN, MODEL_TYPES, isOpenRouter, listPrice, modelNote, modelUse, modelsOf, providerOf, secretTitle, type ModelKind, type ModelRow } from '../models';
import { CardHeader, SectionHead, SecretInput } from '../parts';

/** Save a provider edit at once (a model added or removed, a secret added or removed), with the typed secret for it. */
function secretsSave(name: string, edit: Record<string, unknown>, also: Record<string, unknown> = {}) {
  const typed = draft.get().cfg?.provider_edits?.[name];
  if (!draft.saveNow({ ...also, provider_edits: { [name]: { ...typed, ...edit } } })) return false;
  if (typed)
    draft.edit((c) => {
      delete c.provider_edits?.[name];
      if (c.provider_edits && !Object.keys(c.provider_edits).length) delete c.provider_edits;
    });
  return true;
}

const Logo = ({ name }: { name: string }) => (
  <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-surface-2 text-[13px] font-semibold text-ink-2" aria-hidden>
    {secretTitle(name).charAt(0).toUpperCase()}
  </span>
);

export default function ModelsSection() {
  const [adding, setAdding] = useState<ModelKind | '' | null>(null);
  return (
    <>
      <SectionHead
        title="Models & secrets"
        actions={
          <Button variant="primary" icon={<Plus size={14} />} onClick={() => setAdding('')}>
            Add model
          </Button>
        }
      >
        Which model does each task. Click a model to use it from the next call (saved at once).
      </SectionHead>
      <div className="grid gap-4 xl:grid-cols-2">
        {KINDS.map((k) => (
          <KindCard key={k} kind={k} onAdd={() => setAdding(k)} />
        ))}
      </div>
      <div className="mt-4">
        <Secrets />
      </div>
      {adding !== null && <AddModel initial={adding} onClose={() => setAdding(null)} />}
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
      modelUse(base, c, kind, m.provider, m.id, m.voice);
      next = c[kind];
    });
    if (next && draft.saveNow({ [kind]: next })) connection.notify(`Now using ${m.name || m.id} from the next call`, 'success');
  };
  const switchable = kind === 'judge' || kind === 'cache';
  return (
    <Card>
      <CardHeader
        icon={<Cpu size={16} />}
        title={t.title}
        subtitle={t.about}
        actions={
          <IconButton size="sm" label={`Add a ${t.title} model`} icon={<Plus size={14} />} onClick={onAdd} />
        }
      />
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
                    <small className="block truncate text-xs text-muted">{ok ? modelNote(kind, m) : `Add a secret for ${secretTitle(m.provider)} below`}</small>
                  </span>
                  {on && <CheckCircle size={18} weight="fill" className="shrink-0 text-accent" aria-hidden />}
                </button>
                {m.added && !on && (
                  <IconButton
                    size="sm"
                    label={`Remove ${m.name || m.id}`}
                    icon={<Trash size={14} />}
                    onClick={() => secretsSave(m.provider, { models: (providerOf(base, m.provider)?.models || []).filter((x: any) => x.kind !== kind || x.id !== m.id) })}
                  />
                )}
              </div>
            );
          })}
        </div>
        {t.fallbacks && <Fallbacks kind={kind} list={list.filter((m) => ready(m.provider))} />}
      </CardBody>
    </Card>
  );
}

/** Tried in order when the primary model fails. */
function Fallbacks({ kind, list }: { kind: ModelKind; list: ModelRow[] }) {
  const { cfg } = useSettings();
  const cur = cfg[kind];
  const fbs: any[] = cur.fallbacks || [];
  const free = list.filter((m) => !(m.provider === cur.provider && m.id === cur.model) && !fbs.some((f) => f.provider === m.provider && f.model === m.id));
  const move = (i: number, d: number) =>
    draft.edit((c) => {
      const l = c[kind].fallbacks;
      [l[i], l[i + d]] = [l[i + d], l[i]];
    });
  return (
    <div className="grid gap-1.5 border-t border-hairline pt-3">
      <span className="text-[13px] font-medium text-ink-2">Fallbacks</span>
      <p className="-mt-1 text-xs text-muted">Tried in this order when the model in use fails. Saved with the save bar.</p>
      {fbs.map((f, i) => (
        <div key={`${f.provider}|${f.model}|${i}`} className="flex items-center gap-1 rounded-lg bg-surface-2 py-1 pl-2.5 pr-1 text-[13px]">
          <span className="w-5 text-xs text-muted tabular">{i + 1}.</span>
          <span className="min-w-0 flex-1 truncate">
            {list.find((m) => m.provider === f.provider && m.id === f.model)?.name || f.model} <span className="text-muted">· {secretTitle(f.provider)}</span>
          </span>
          <IconButton size="sm" label="Move up" icon={<ArrowUp size={14} />} disabled={i === 0} onClick={() => move(i, -1)} />
          <IconButton size="sm" label="Move down" icon={<ArrowDown size={14} />} disabled={i === fbs.length - 1} onClick={() => move(i, 1)} />
          <IconButton size="sm" label="Remove fallback" icon={<X size={14} />} onClick={() => draft.edit((c) => c[kind].fallbacks.splice(i, 1))} />
        </div>
      ))}
      {free.length > 0 ? (
        <Select
          aria-label={`Add a ${MODEL_TYPES[kind].title} fallback`}
          value=""
          onChange={(e) => {
            const m = free[+e.target.value];
            if (m) draft.edit((c) => (c[kind].fallbacks ||= []).push({ provider: m.provider, model: m.id, voice: kind === 'tts' ? m.voice || '' : '' }));
          }}
        >
          <option value="">Add a fallback…</option>
          {free.map((m, i) => (
            <option key={`${m.provider}|${m.id}`} value={i}>{`${m.name || m.id} · ${secretTitle(m.provider)}`}</option>
          ))}
        </Select>
      ) : (
        !fbs.length && <p className="text-xs text-muted">Add another model (with its secret) to have one to fall back on.</p>
      )}
    </div>
  );
}

// ── Adding a model: its type, its secret, then the model; it is tried before it joins ──

const lists: Partial<Record<ModelKind, { loading?: boolean; models?: any[]; error?: string }>> = {};

function AddModel({ initial, onClose }: { initial: ModelKind | ''; onClose: () => void }) {
  const { base, cfg } = useSettings();
  const [kind, setKind] = useState<ModelKind | ''>(initial);
  const [secret, setSecret] = useState('openrouter');
  const [id, setId] = useState('');
  const [voice, setVoice] = useState('');
  const [find, setFind] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [, bump] = useState(0);
  const hearing = useHearing();
  const typed = (n: string) => cfg.provider_edits?.[n]?.api_key;
  const secrets = useMemo(
    () =>
      kind
        ? (base.providers || [])
            .filter((p: any) => p.serves.includes(kind) && p.api !== 'deepgram' && p.api !== 'fish' && (p.has_key || typed(p.name) || p.name === 'openrouter'))
            .sort((a: any, b: any) => Number(b.name === 'openrouter') - Number(a.name === 'openrouter'))
        : [],
    [kind, base, cfg], // eslint-disable-line react-hooks/exhaustive-deps
  );
  const listed = !!kind && isOpenRouter(providerOf(base, secret));
  const state = kind ? lists[kind] : undefined;
  useEffect(() => {
    if (!kind || !listed || lists[kind]?.models || lists[kind]?.loading) return;
    lists[kind] = { loading: true };
    bump((x) => x + 1);
    fetch(`https://openrouter.ai/api/v1/models?output_modalities=${MODEL_TYPES[kind].list}`)
      .then((r) => (r.ok ? r.json() : Promise.reject(new Error())))
      .then((j) => {
        lists[kind] = { models: j.data.filter((m: any) => !m.id.endsWith(':batch') && (MODEL_TYPES[kind].fits?.(m) ?? true)) };
      })
      .catch(() => {
        lists[kind] = { error: "OpenRouter's list could not be fetched. Try again." };
      })
      .finally(() => bump((x) => x + 1));
  }, [kind, listed]);
  const chosen = listed ? state?.models?.find((m) => m.id === id) : null;
  const added = (providerOf(base, secret)?.models || []).filter((m: any) => m.kind === kind).map((m: any) => m.id);
  const q = find.trim().toLowerCase();
  const rows = (state?.models || []).filter((m) => !added.includes(m.id) && `${m.name} ${m.id}`.toLowerCase().includes(q)).slice(0, 200);
  const readyToAdd = !busy && !!kind && !!id.trim() && (kind !== 'tts' || !!voice.trim()) && (!listed || !!chosen);

  const reset = (k: ModelKind | '', s = 'openrouter') => {
    setKind(k);
    setSecret(s);
    setId('');
    setVoice('');
    setFind('');
    setError(null);
  };
  const add = async () => {
    if (!kind || !readyToAdd) return;
    const p = providerOf(base, secret);
    if (!p?.ready && !typed(secret)) return setError(`Add a secret for ${secretTitle(secret)} first.`);
    const m = chosen || { id: id.trim(), name: id.trim() };
    const model = { id: m.id, kind, name: m.name, price: listPrice(kind, m), voice: voice.trim() };
    let found: any = { first_ms: 0, streamed: false, note: 'Not checked: vesperd checks speech and text models only' };
    if (MODEL_TYPES[kind].checked) {
      setBusy(true);
      setError(null);
      const c = await checkModel(secret, model);
      setBusy(false);
      if (!c.ok) return setError(c.error || 'The check failed');
      found = { first_ms: Math.max(1, c.first_ms || 1), streamed: !!c.streamed, note: c.note || '' };
    }
    let next: any = null;
    draft.edit((c) => {
      modelUse(base, c, kind, secret, model.id, model.voice);
      next = c[kind];
    });
    const models = [...(p?.models || []).filter((x: any) => x.kind !== kind || x.id !== model.id), { ...model, ...found }];
    if (secretsSave(secret, { models }, { [kind]: next })) {
      connection.notify(`Now using ${model.name} from the next call`, 'success');
      onClose();
    }
  };
  const hear = async (v: string) => {
    setVoice(v);
    if (!id.trim() || !v.trim()) return setError('Give the model and the voice first.');
    setError(null);
    const e = await hearVoice(secret, id.trim(), v.trim());
    if (e) setError(e);
  };

  return (
    <Dialog
      open
      wide
      onClose={onClose}
      title="Add a model"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" icon={<Plus size={14} />} onClick={add} disabled={!readyToAdd} loading={busy}>
            {busy ? 'Checking…' : 'Add model'}
          </Button>
        </>
      }
    >
      <div className="grid gap-4">
        <fieldset className="grid gap-1.5">
          <legend className="mb-1.5 text-[13px] font-medium text-ink-2">Type</legend>
          <div className="flex flex-wrap gap-1.5">
            {KINDS.map((k) => (
              <Chip key={k} on={k === kind} onClick={() => reset(k)}>
                {MODEL_TYPES[k].title}
              </Chip>
            ))}
          </div>
        </fieldset>
        {kind && (
          <fieldset className="grid gap-1.5">
            <legend className="mb-1.5 text-[13px] font-medium text-ink-2">Secret</legend>
            <div className="flex flex-wrap gap-1.5">
              {secrets.map((p: any) => (
                <Chip key={p.name} on={p.name === secret} onClick={() => reset(kind, p.name)}>
                  {secretTitle(p.name)}
                </Chip>
              ))}
            </div>
            {MODEL_BUILT_IN[kind] && <p className="text-xs text-muted">Deepgram’s and Fish Audio’s models are already on the list.</p>}
          </fieldset>
        )}
        {kind &&
          (listed ? (
            <div className="grid gap-2">
              <label className="relative">
                <span className="sr-only">Find a model</span>
                <MagnifyingGlass size={14} className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted" aria-hidden />
                <Input value={find} onChange={(e) => setFind(e.target.value)} placeholder="Find a model" className="pl-8" />
              </label>
              <div role="radiogroup" aria-label="Model" className="grid max-h-72 gap-0.5 overflow-y-auto rounded-xl border border-hairline p-1">
                {!state || state.loading ? (
                  <p className="flex items-center gap-2 p-3 text-xs text-muted">
                    <Spinner size={12} /> Loading OpenRouter’s models…
                  </p>
                ) : state.error ? (
                  <p className="p-3 text-xs text-error">{state.error}</p>
                ) : !rows.length ? (
                  <p className="p-3 text-xs text-muted">No model matches.</p>
                ) : (
                  rows.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      role="radio"
                      aria-checked={m.id === id}
                      onClick={() => {
                        setId(m.id);
                        setError(null);
                        setVoice(m.supported_voices?.[0] || '');
                      }}
                      className={cn('flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left', m.id === id ? 'bg-accent-soft' : 'hover:bg-surface-2')}
                    >
                      <span className="min-w-0 flex-1">
                        <b className="block truncate text-[13px] font-medium text-ink">{m.name}</b>
                        <small className="block truncate text-xs text-muted">{[m.id, listPrice(kind, m)].filter(Boolean).join(' · ')}</small>
                      </span>
                      {m.id === id && <CheckCircle size={16} weight="fill" className="text-accent" />}
                    </button>
                  ))
                )}
              </div>
            </div>
          ) : (
            <Field label="Model name" hint={`As ${secretTitle(secret)} names it.`}>
              {(p) => <Input {...p} spellCheck={false} value={id} onChange={(e) => setId(e.target.value)} />}
            </Field>
          ))}
        {kind === 'tts' &&
          (listed ? (
            chosen?.supported_voices?.length ? (
              <fieldset className="grid gap-1.5">
                <legend className="mb-1.5 text-[13px] font-medium text-ink-2">Voice (click to hear a sample)</legend>
                <div className="flex flex-wrap gap-1.5">
                  {chosen.supported_voices.map((v: string) => (
                    <Chip key={v} on={v === voice} onClick={() => hear(v)}>
                      {hearing === `${secret}|${id}|${v}` ? <Spinner size={11} /> : <Play size={11} weight="fill" />}
                      {v}
                    </Chip>
                  ))}
                </div>
              </fieldset>
            ) : null
          ) : (
            <div className="grid gap-2 sm:grid-cols-[1fr_auto] sm:items-end">
              <Field label="Voice" hint="The voice’s name or ID.">
                {(p) => <Input {...p} spellCheck={false} value={voice} onChange={(e) => setVoice(e.target.value)} />}
              </Field>
              <Button icon={<Play size={14} weight="fill" />} loading={hearing === `${secret}|${id.trim()}|${voice.trim()}`} onClick={() => hear(voice)} className="sm:mb-[22px]">
                Play a sample
              </Button>
            </div>
          ))}
        {kind && !MODEL_TYPES[kind].checked && <p className="text-xs text-muted">vesperd can’t try embedding models yet: this one is added without a check.</p>}
        {error && (
          <p className="text-[13px] text-error" role="alert">
            {error}
          </p>
        )}
      </div>
    </Dialog>
  );
}

function Chip({ on, onClick, children }: { on: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button type="button" aria-pressed={on} onClick={onClick} className={cn('inline-flex h-8 items-center gap-1.5 rounded-full border px-3 text-[13px] font-medium transition-colors', on ? 'border-ink-2 bg-ink-2 text-canvas' : 'border-hairline-strong text-ink-2 hover:bg-surface-2')}>
      {children}
    </button>
  );
}

// ── Secrets ──

function Secrets() {
  const { base, cfg } = useSettings();
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const used = (name: string) => KINDS.some((k) => cfg[k]?.provider === name) || ['stt', 'llm', 'tts'].some((k) => (cfg[k]?.fallbacks || []).some((f: any) => f.provider === name));
  const rows = (base.providers || []).filter((p: any) => p.has_key).sort((a: any, b: any) => secretTitle(a.name).localeCompare(secretTitle(b.name)));
  return (
    <Card>
      <CardHeader
        icon={<LockSimple size={16} />}
        title="Secrets"
        subtitle="API keys for the providers. Write-only: never shown again, only replaced."
        actions={
          <Button size="sm" icon={<Plus size={14} />} onClick={() => setAdding(true)}>
            Add secret
          </Button>
        }
      />
      <CardBody className="grid gap-3">
        {rows.map((p: any) => (
          <div key={p.name} className="grid items-end gap-2 sm:grid-cols-[1fr_auto]">
            <SecretInput label={secretTitle(p.name)} saved value={cfg.provider_edits?.[p.name]?.api_key || ''} onChange={(v) => draft.edit((c) => editProvider(c, base, p.name, 'api_key', v))} hint={`${p.base_url} · Type to replace it (saved with the save bar).`} />
            {!used(p.name) ? (
              <Button
                variant={removing === p.name ? 'danger' : 'ghost'}
                icon={<Trash size={14} />}
                className="sm:mb-[22px]"
                onClick={() => {
                  if (removing !== p.name) return setRemoving(p.name);
                  setRemoving(null);
                  secretsSave(p.name, { remove: true });
                }}
                onBlur={() => setRemoving((r) => (r === p.name ? null : r))}
              >
                {removing === p.name ? 'Remove it and its models' : 'Remove'}
              </Button>
            ) : (
              <Badge className="sm:mb-[28px]" title="A task uses it, so it can’t be removed">
                In use
              </Badge>
            )}
          </div>
        ))}
        {!rows.length && <p className="text-[13px] text-muted">No secrets yet. Add one to use a provider’s models.</p>}
        {Object.keys(cfg.provider_edits || {}).some((n) => !rows.some((p: any) => p.name === n)) && <p className="text-xs text-muted">New keys are saved with the save bar.</p>}
      </CardBody>
      {adding && <AddSecret onClose={() => setAdding(false)} />}
    </Card>
  );
}

function AddSecret({ onClose }: { onClose: () => void }) {
  const { base } = useSettings();
  const [name, setName] = useState('');
  const [value, setValue] = useState('');
  const [addr, setAddr] = useState('');
  const [error, setError] = useState<string | null>(null);
  const known = (base.providers || []).find((p: any) => p.name.toLowerCase() === name.trim().toLowerCase() || secretTitle(p.name).toLowerCase() === name.trim().toLowerCase());
  const save = () => {
    const n = known?.name || name.trim();
    if (!n || !value.trim()) return setError('Give it a name and the secret.');
    if (!known && !/^[A-Za-z0-9 ._-]{1,40}$/.test(n)) return setError('A name takes up to 40 letters, digits, spaces, dots, dashes or underscores.');
    if (known?.has_key) return setError(`There is already a secret for ${secretTitle(n)}. Type over it in the list to replace it.`);
    if (addr.trim() && !/^https?:\/\//.test(addr.trim())) return setError('The address must start with https:// or http://');
    if (secretsSave(n, { base_url: known ? known.base_url : addr.trim() || providerOf(base, 'openrouter')?.base_url, api_key: value.trim() })) {
      connection.notify(`${name.trim()} added`, 'success');
      onClose();
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title="Add a secret"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" icon={<Plus size={14} />} onClick={save}>
            Add secret
          </Button>
        </>
      }
    >
      <form
        className="grid gap-4"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <Field label="Name" hint={known ? `Known: ${secretTitle(known.name)} (${known.base_url})` : 'OpenAI, Deepgram, Fish Audio, Groq… or your own name for another OpenRouter key or server.'}>
          {(p) => <Input {...p} autoComplete="off" spellCheck={false} value={name} onChange={(e) => setName(e.target.value)} />}
        </Field>
        <Field label="Secret">
          {(p) => <Input {...p} type="password" autoComplete="new-password" spellCheck={false} value={value} onChange={(e) => setValue(e.target.value)} />}
        </Field>
        {!known && (
          <Field label="API address" hint="An OpenAI-compatible API. Leave empty for OpenRouter.">
            {(p) => <Input {...p} type="url" spellCheck={false} placeholder="https://…/v1" value={addr} onChange={(e) => setAddr(e.target.value)} />}
          </Field>
        )}
        {error && (
          <p className="text-[13px] text-error" role="alert">
            {error}
          </p>
        )}
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
