// Providers: a list on the left (a select on a phone), the chosen one's keys,
// connection and models by task on the right, and a pane where the setup
// agent adds a new one (classic provListHtml, provPane, provTaskHtml,
// provAvailHtml, provModelRow, modelVoicesHtml, setupPane, onProviderOp).
// Everything here is saved at once, not with the save bar.

import { ArrowsClockwise, CheckCircle, Hourglass, Key, MagicWand, MagnifyingGlass, Play, Plug, Plus, Sparkle, SpeakerHigh, Trash, WarningCircle, X } from '@phosphor-icons/react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Badge, Button, Card, CardBody, Field, IconButton, Input, Select, Spinner, Tabs, Textarea, cn } from '../../../components/ui';
import { connection } from '../../../lib/connection';
import { checkModel, hearVoice, useHearing } from '../checks';
import { draft, editProvider, useSettings } from '../draft';
import { MODEL_TYPES, modelNote, modelsOf, providerOf, secretTitle, type ModelKind, type ModelRow } from '../models';
import { CardHeader } from '../parts';
import {
  forgetLists,
  keyInUse,
  keyNameError,
  keysEdit,
  modelUsers,
  modelVoices,
  providerInUse,
  providerOp,
  rememberVoice,
  saveProvider,
  useModelList,
  voiceName,
  withVoices,
  type ListedVoice,
  type SetupStep,
} from '../providers';
import { VoicePicker } from '../VoicePicker';

/** The tasks a provider's models are listed by. */
const TASKS: ModelKind[] = ['llm', 'stt', 'tts', 'judge', 'cache'];
const servesOf = (p: any): ModelKind[] => TASKS.filter((t) => (p?.serves || []).includes(t));
const sorted = (base: any) => [...(base?.providers || [])].sort((a, b) => Number(b.ready) - Number(a.ready) || secretTitle(a.name).localeCompare(secretTitle(b.name)));

/** A provider's initial, as its logo. */
export const Logo = ({ name, icon }: { name: string; icon?: ReactNode }) => (
  <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-surface-2 text-[13px] font-semibold text-ink-2" aria-hidden>
    {icon ?? secretTitle(name).charAt(0).toUpperCase()}
  </span>
);

/** Which provider and task to show (from a task card's add button); `n` makes each ask new. */
export interface ProviderFocus {
  provider: string;
  kind: ModelKind;
  n: number;
}

/** The Providers card. */
export function Providers({ focus }: { focus?: ProviderFocus | null }) {
  const { base, cfg } = useSettings();
  const [sel, setSel] = useState('');
  const [tabs, setTabs] = useState<Record<string, ModelKind>>({});
  const [setup, setSetup] = useState<SetupState | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const list = sorted(base);
  // At first: the LLM's provider, when it is set up.
  const first = providerOf(base, cfg.llm?.provider)?.ready ? cfg.llm.provider : list[0]?.name;
  const shown = sel === 'new' || providerOf(base, sel) ? sel : first || 'new';
  useEffect(() => {
    if (!focus) return;
    setSel(focus.provider);
    setTabs((t) => ({ ...t, [focus.provider]: focus.kind }));
    ref.current?.scrollIntoView?.({ block: 'start', behavior: 'smooth' });
  }, [focus]);
  const choose = (name: string) => {
    if (name === 'new' && setup && !setup.busy && (setup.result || setup.replace)) setSetup(null);
    setSel(name);
  };
  const resetup = (p: any) => {
    setSetup({ form: { ...BLANK, name: p.name, base_url: p.base_url, tasks: servesOf(p).filter((t) => t !== 'cache') }, steps: [], replace: true });
    setSel('new');
  };
  const item = (id: string, title: string, sub: string, logo: ReactNode, off = false) => (
    <button key={id} type="button" aria-current={shown === id} onClick={() => choose(id)} className={cn('flex min-w-0 items-center gap-2.5 rounded-xl px-2 py-1.5 text-left transition-colors', shown === id ? 'bg-accent-soft' : 'hover:bg-surface-2', off && 'opacity-70')}>
      {logo}
      <span className="min-w-0 flex-1">
        <b className="block truncate text-[13px] font-medium text-ink">{title}</b>
        <small className="block truncate text-xs text-muted">{sub}</small>
      </span>
    </button>
  );
  return (
    <div ref={ref} className="scroll-mt-20">
      <Card>
        <CardHeader icon={<Plug size={16} />} title="Providers" subtitle="Each provider’s keys, how VESPER reaches it, and its models by task. Saved at once." />
        <CardBody className="grid gap-4 lg:grid-cols-[220px_minmax(0,1fr)]">
          <nav aria-label="Providers" className="hidden content-start gap-0.5 lg:grid">
            <Button size="sm" icon={<Plus size={14} />} onClick={() => choose('new')} className="mb-1.5 justify-start" aria-current={shown === 'new'}>
              Add provider
            </Button>
            {list.map((p) => item(p.name, secretTitle(p.name), p.ready ? servesOf(p).map((t) => MODEL_TYPES[t].title).join(' · ') || 'No tasks yet' : 'Not set up', <Logo name={p.name} />, !p.ready))}
          </nav>
          <div className="flex gap-2 lg:hidden">
            <Select aria-label="Provider" value={shown} onChange={(e) => choose(e.target.value)} className="min-w-0 flex-1">
              {list.map((p) => (
                <option key={p.name} value={p.name}>{`${secretTitle(p.name)}${p.ready ? '' : ' (not set up)'}`}</option>
              ))}
              <option value="new">Add a provider…</option>
            </Select>
          </div>
          <section className="min-w-0" aria-live="polite">
            {shown === 'new' ? (
              <Setup state={setup} setState={setSetup} onOpen={(name) => setSel(name)} />
            ) : (
              <ProviderPane key={shown} p={providerOf(base, shown)} tab={tabs[shown]} setTab={(k) => setTabs((t) => ({ ...t, [shown]: k }))} onResetup={resetup} />
            )}
          </section>
        </CardBody>
      </Card>
    </div>
  );
}

// ── One provider ──

/** A model being checked before it joins (`checking`), or why it didn't. */
type Adding = Record<string, string>;

function ProviderPane({ p, tab, setTab, onResetup }: { p: any; tab?: ModelKind; setTab: (k: ModelKind) => void; onResetup: (p: any) => void }) {
  const { cfg } = useSettings();
  const [conn, setConn] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [adding, setAdding] = useState<Adding>({});
  if (!p) return null;
  const tasks = servesOf(p);
  const kind = tab && tasks.includes(tab) ? tab : tasks[0];
  const used = providerInUse(cfg, p.name);
  return (
    <div className="grid gap-4">
      <div className="flex flex-wrap items-center gap-3">
        <Logo name={p.name} />
        <div className="min-w-0 flex-1">
          <h3 className="flex items-center gap-2 text-[15px] font-medium text-ink">
            {secretTitle(p.name)}
            <Badge tone={p.ready ? 'success' : 'neutral'} dot={p.ready}>
              {p.ready ? 'Ready' : 'Needs a key'}
            </Badge>
          </h3>
          <p className="break-all text-xs text-muted">{p.base_url}</p>
        </div>
        <div className="flex flex-wrap gap-1.5">
          <Button size="sm" icon={<Plug size={14} />} aria-expanded={conn} onClick={() => setConn((x) => !x)}>
            Connection
          </Button>
          <Button size="sm" icon={<MagicWand size={14} />} onClick={() => onResetup(p)}>
            Set up again
          </Button>
          {used ? (
            <Badge title="A task or an agent uses it, so it can’t be removed">In use</Badge>
          ) : (
            <Button
              size="sm"
              variant={removing ? 'danger' : 'ghost'}
              icon={<Trash size={14} />}
              onBlur={() => setRemoving(false)}
              onClick={() => {
                if (!removing) return setRemoving(true);
                setRemoving(false);
                if (saveProvider(p.name, { remove: true })) connection.notify(`${secretTitle(p.name)} removed`, 'success');
              }}
            >
              {removing ? 'Remove it and its models' : 'Remove'}
            </Button>
          )}
        </div>
      </div>
      {conn && <Connection p={p} onDone={() => setConn(false)} />}
      <Keys p={p} />
      {!tasks.length ? (
        <p className="text-[13px] text-muted">It serves no task yet. Use “Set up again” and VESPER finds how to reach its models.</p>
      ) : (
        <div className="grid gap-3">
          <Tabs label={`${secretTitle(p.name)}’s tasks`} items={tasks.map((t) => ({ id: t, label: MODEL_TYPES[t].title }))} value={kind} onChange={setTab} />
          {p.ready ? <TaskModels key={kind} p={p} kind={kind} adding={adding} setAdding={setAdding} /> : <p className="text-[13px] text-muted">Add its main key above to use its models.</p>}
        </div>
      )}
    </div>
  );
}

/** How VESPER reaches it, as JSON (api, extra, stt and tts wires, list, voices). */
function Connection({ p, onDone }: { p: any; onDone: () => void }) {
  const [text, setText] = useState(() => JSON.stringify(p.connection ?? {}, null, 2));
  const [error, setError] = useState<string | null>(null);
  const save = () => {
    let c: unknown;
    try {
      c = JSON.parse(text);
    } catch (e) {
      return setError(`Not valid JSON: ${(e as Error).message}`);
    }
    if (!c || typeof c !== 'object' || Array.isArray(c)) return setError('The connection is a JSON object');
    forgetLists(p.name);
    if (saveProvider(p.name, { connection: c })) {
      connection.notify('Connection saved', 'success');
      onDone();
    }
  };
  return (
    <div className="grid gap-2 rounded-xl border border-hairline p-3">
      <Field label="Connection" hint="How VESPER reaches it: its API, extra request fields, speech wires, and how it lists models and voices." error={error || undefined}>
        {(f) => (
          <Textarea
            {...f}
            rows={10}
            spellCheck={false}
            className="font-mono text-[12.5px]"
            value={text}
            onChange={(e) => {
              setText(e.target.value);
              setError(null);
            }}
          />
        )}
      </Field>
      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" onClick={onDone}>
          Cancel
        </Button>
        <Button size="sm" variant="primary" onClick={save}>
          Save connection
        </Button>
      </div>
    </div>
  );
}

/** The main key, and named backups an agent's fallback rules can name. Write-only. */
function Keys({ p }: { p: any }) {
  const { base, cfg } = useSettings();
  const typed = cfg.provider_edits?.[p.name]?.api_key || '';
  const [name, setName] = useState('');
  const [key, setKey] = useState('');
  const [error, setError] = useState<string | null>(null);
  const saveMain = () => {
    if (!typed) return setError('Paste the key first');
    forgetLists(p.name);
    if (saveProvider(p.name, {})) connection.notify('Key saved', 'success');
  };
  const add = () => {
    const e = keyNameError(p, name) || (!key.trim() ? 'Paste the key' : null);
    if (e) return setError(e);
    if (saveProvider(p.name, { keys: keysEdit(p, { name, key }) })) {
      connection.notify(`${name.trim()} key added`, 'success');
      setName('');
      setKey('');
      setError(null);
    }
  };
  return (
    <div className="grid gap-2">
      <div>
        <h4 className="flex items-center gap-1.5 text-[13px] font-medium text-ink-2">
          <Key size={14} className="text-muted" aria-hidden />
          Keys
        </h4>
        <p className="text-xs text-muted">The main key, and backups an agent’s fallback rules can name. Never shown again, only replaced.</p>
      </div>
      <ul className="grid gap-1.5" aria-label={`${secretTitle(p.name)} keys`}>
        <li className="grid grid-cols-[64px_minmax(0,1fr)_auto] items-center gap-2">
          <span className="text-[13px] text-ink-2">Main</span>
          <Input
            type="password"
            autoComplete="new-password"
            spellCheck={false}
            aria-label={`${secretTitle(p.name)} main key`}
            placeholder={p.has_key ? '•••••••••••• · type to replace' : 'Paste the key'}
            value={typed}
            onChange={(e) => {
              setError(null);
              draft.edit((c) => editProvider(c, base, p.name, 'api_key', e.target.value));
            }}
            onKeyDown={(e) => e.key === 'Enter' && saveMain()}
          />
          <Button size="sm" onClick={saveMain} disabled={!typed}>
            Save
          </Button>
        </li>
        {(p.keys || []).map((k: string) => (
          <li key={k} className="grid grid-cols-[64px_minmax(0,1fr)_auto] items-center gap-2">
            <span className="truncate text-[13px] text-ink-2" title={k}>
              {k}
            </span>
            <span className="truncate font-mono text-xs text-muted" aria-label="Saved">
              ••••••••••••
            </span>
            {keyInUse(cfg, p.name, k) ? (
              <Badge title="A rule uses this key">In use</Badge>
            ) : (
              <Button
                size="sm"
                variant="ghost"
                icon={<X size={14} />}
                onClick={() => saveProvider(p.name, { keys: keysEdit(p, undefined, k) }) && connection.notify(`${k} key removed`, 'success')}
              >
                Remove
              </Button>
            )}
          </li>
        ))}
      </ul>
      <form
        className="grid gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)_auto]"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <Input aria-label="New key name" placeholder="Name, e.g. Backup" spellCheck={false} value={name} onChange={(e) => (setName(e.target.value), setError(null))} />
        <Input aria-label="New key" type="password" autoComplete="new-password" spellCheck={false} placeholder="Paste the key" value={key} onChange={(e) => (setKey(e.target.value), setError(null))} />
        <Button type="submit" size="md" icon={<Plus size={14} />}>
          Add key
        </Button>
      </form>
      {error && (
        <p className="text-xs text-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

// ── A provider's models for one task ──

function TaskModels({ p, kind, adding, setAdding }: { p: any; kind: ModelKind; adding: Adding; setAdding: (fn: (a: Adding) => Adding) => void }) {
  const { base, cfg } = useSettings();
  const [find, setFind] = useState('');
  const [name, setName] = useState('');
  const [voice, setVoice] = useState('');
  const [listVoice, setListVoice] = useState<Record<string, string>>({});
  const [picking, setPicking] = useState<{ model: string; then: (v: string, info?: ListedVoice) => void } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [list, retry] = useModelList(p.name, kind, !!p.lists);
  const mine = modelsOf(base, cfg, kind).filter((m) => m.provider === p.name);
  const have = new Set(mine.map((m) => m.id));
  const q = find.trim().toLowerCase();
  const avail = (list?.items || []).filter((m) => !have.has(m.id) && `${m.name} ${m.id}`.toLowerCase().includes(q));
  const pending = Object.entries(adding).filter(([k]) => k.startsWith(`${kind}|`) && !have.has(k.slice(kind.length + 1)) && !avail.some((m) => `${kind}|${m.id}` === k));

  const add = async (model: { id: string; name: string; price: string; voice: string }) => {
    const k = `${kind}|${model.id}`;
    const m = { ...model, kind };
    let found = { first_ms: 0, streamed: false, note: 'Not checked: vesperd checks speech and text models only' };
    if (MODEL_TYPES[kind].checked) {
      setAdding((a) => ({ ...a, [k]: 'checking' }));
      const c = await checkModel(p.name, m);
      if (!c.ok) return setAdding((a) => ({ ...a, [k]: c.error || 'It did not work' }));
      found = { first_ms: Math.max(1, c.first_ms || 1), streamed: !!c.streamed, note: c.note || '' };
    }
    setAdding((a) => Object.fromEntries(Object.entries(a).filter(([x]) => x !== k)));
    const now = providerOf(draft.get().base, p.name)?.models || [];
    if (saveProvider(p.name, { models: [...now.filter((x: any) => x.kind !== kind || x.id !== m.id), { ...m, ...found }] })) connection.notify(`${m.name || m.id} works: added`, 'success');
  };
  const addListed = (id: string) => {
    const m = list?.items?.find((x) => x.id === id);
    if (!m) return;
    if (kind === 'tts') {
      const v = listVoice[id] || m.voices[0] || voice.trim();
      if (!v && p.has_voices) return setPicking({ model: m.id, then: (picked, info) => (remember(info), void add({ id: m.id, name: m.name, price: m.price, voice: picked })) });
      if (!v) return setError('Type its voice under “Add by name” first');
      return void add({ id: m.id, name: m.name, price: m.price, voice: v });
    }
    void add({ id: m.id, name: m.name, price: m.price, voice: '' });
  };
  const addNamed = () => {
    const id = name.trim();
    if (!id) return setError('Give the model’s name');
    if (kind === 'tts' && !voice.trim()) return setError('Give its voice');
    setError(null);
    setName('');
    void add({ id, name: id, price: '', voice: voice.trim() });
  };
  const remember = (info?: ListedVoice) => info && draft.edit((c) => rememberVoice(c, p.name, info));

  return (
    <div className="grid gap-4">
      <div className="grid gap-1.5">
        <Eyebrow icon={<CheckCircle size={14} />}>Added</Eyebrow>
        {mine.map((m) => (
          <AddedModel key={m.id} p={p} kind={kind} m={m} />
        ))}
        {pending.map(([k, v]) => (
          <div key={k} className="flex items-center gap-2 rounded-xl border border-hairline px-3 py-2">
            <span className="min-w-0 flex-1">
              <b className="block truncate text-[13px] font-medium text-ink">{k.slice(kind.length + 1)}</b>
              <small className={cn('block text-xs', v === 'checking' ? 'text-muted' : 'text-error')}>{v === 'checking' ? 'Checking…' : v}</small>
            </span>
            {v === 'checking' ? <Spinner size={14} /> : <IconButton size="sm" label="Dismiss" icon={<X size={14} />} onClick={() => setAdding((a) => Object.fromEntries(Object.entries(a).filter(([x]) => x !== k)))} />}
          </div>
        ))}
        {!mine.length && !pending.length && <p className="text-xs text-muted">None yet.</p>}
      </div>

      {p.lists && (
        <div className="grid gap-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <Eyebrow icon={<MagnifyingGlass size={14} />}>Its models</Eyebrow>
            <label className="relative ml-auto w-full sm:w-64">
              <span className="sr-only">Find a model</span>
              <MagnifyingGlass size={14} className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted" aria-hidden />
              <Input value={find} onChange={(e) => setFind(e.target.value)} placeholder="Find a model" className="h-8 pl-8" />
            </label>
          </div>
          <div className="grid max-h-80 gap-0.5 overflow-y-auto rounded-xl border border-hairline p-1" aria-label={`${secretTitle(p.name)}’s ${MODEL_TYPES[kind].title} models`} role="list">
            {!list || list.loading ? (
              <p className="flex items-center gap-2 p-3 text-xs text-muted">
                <Spinner size={12} /> Loading its models…
              </p>
            ) : list.error ? (
              <p className="flex flex-wrap items-center gap-2 p-3 text-xs text-error">
                {list.error}
                <Button size="sm" variant="ghost" icon={<ArrowsClockwise size={14} />} onClick={retry}>
                  Try again
                </Button>
              </p>
            ) : !avail.length ? (
              <p className="p-3 text-xs text-muted">{list.items?.length ? 'No other model matches.' : 'Its list has no models for this task: add one by name below.'}</p>
            ) : (
              avail.slice(0, 80).map((m) => {
                const busy = adding[`${kind}|${m.id}`];
                return (
                  <div key={m.id} role="listitem" className="flex flex-wrap items-center gap-2 rounded-lg px-2.5 py-1.5 hover:bg-surface-2">
                    <span className="min-w-0 flex-1">
                      <b className="block truncate text-[13px] font-medium text-ink">{m.name}</b>
                      <small className="block truncate text-xs text-muted">{[m.id !== m.name ? m.id : '', m.price].filter(Boolean).join(' · ')}</small>
                      {busy && busy !== 'checking' && <small className="block text-xs text-error">{busy}</small>}
                    </span>
                    {kind === 'tts' && m.voices.length > 0 && (
                      <Select aria-label={`Voice for ${m.name}`} value={listVoice[m.id] || m.voices[0]} onChange={(e) => setListVoice((v) => ({ ...v, [m.id]: e.target.value }))} className="h-8 w-auto max-w-40">
                        {m.voices.map((v) => (
                          <option key={v}>{v}</option>
                        ))}
                      </Select>
                    )}
                    {busy === 'checking' ? (
                      <span className="flex items-center gap-1.5 text-xs text-muted">
                        <Hourglass size={14} aria-hidden /> Checking…
                      </span>
                    ) : (
                      <Button size="sm" icon={<Plus size={14} />} onClick={() => addListed(m.id)} aria-label={`Add ${m.name}`}>
                        Add
                      </Button>
                    )}
                  </div>
                );
              })
            )}
            {avail.length > 80 && <p className="p-2 text-xs text-muted">{`${avail.length - 80} more: search to narrow.`}</p>}
          </div>
        </div>
      )}

      <form
        className="grid gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          addNamed();
        }}
      >
        <Eyebrow icon={<Plus size={14} />}>Add by name</Eyebrow>
        <div className={cn('grid items-end gap-2', kind === 'tts' ? 'sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]' : 'sm:grid-cols-[minmax(0,1fr)_auto]')}>
          <Field label="Model">{(f) => <Input {...f} spellCheck={false} placeholder={`As ${secretTitle(p.name)} names it`} value={name} onChange={(e) => (setName(e.target.value), setError(null))} />}</Field>
          {kind === 'tts' && (
            <Field label="Voice">
              {(f) => (
                <div className="flex gap-1.5">
                  <Input {...f} spellCheck={false} placeholder={p.has_voices ? 'Choose one, or type its ID' : 'Its name or ID'} value={voice} onChange={(e) => (setVoice(e.target.value), setError(null))} />
                  {p.has_voices && (
                    <Button
                      type="button"
                      onClick={() => {
                        if (!name.trim()) return setError('Type the model first, so the voices can be played');
                        setPicking({ model: name.trim(), then: (v, info) => (remember(info), setVoice(v)) });
                      }}
                    >
                      Choose
                    </Button>
                  )}
                </div>
              )}
            </Field>
          )}
          <Button type="submit" variant="primary" icon={<Plus size={14} />}>
            {MODEL_TYPES[kind].checked ? 'Add and check' : 'Add'}
          </Button>
        </div>
        <p className="text-xs text-muted">{MODEL_TYPES[kind].checked ? 'Each model is tried once with a short sample before it is added.' : 'vesperd can’t try embedding models yet: this one is added without a check.'}</p>
        {error && (
          <p className="text-xs text-error" role="alert">
            {error}
          </p>
        )}
      </form>
      {picking && <VoicePicker provider={p.name} model={picking.model} current={voice} onPick={picking.then} onClose={() => setPicking(null)} />}
    </div>
  );
}

const Eyebrow = ({ icon, children }: { icon: ReactNode; children: ReactNode }) => (
  <h4 className="flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-muted">
    <span aria-hidden>{icon}</span>
    {children}
  </h4>
);

/** An added model: what its check found, who uses it, a sample (speech), its voices, remove. */
function AddedModel({ p, kind, m }: { p: any; kind: ModelKind; m: ModelRow }) {
  const { cfg } = useSettings();
  const hearing = useHearing();
  const users = modelUsers(cfg, p.name, kind, m.id);
  const voice = m.voice || modelVoices(draft.get().base, cfg, p.name, m.id)[0] || cfg.tts.voice;
  const [error, setError] = useState<string | null>(null);
  const hear = async () => {
    setError(null);
    const e = await hearVoice(p.name, m.id, voice);
    if (e) setError(e);
  };
  return (
    <div className="grid gap-2 rounded-xl border border-hairline px-3 py-2">
      <div className="flex items-center gap-1">
        <span className="min-w-0 flex-1">
          <b className="block truncate text-[13px] font-medium text-ink">{m.name || m.id}</b>
          <small className="block text-xs text-muted">
            {modelNote(kind, m)}
            {users.length > 0 && ` · used by ${users.join(', ')}`}
          </small>
        </span>
        {kind === 'tts' && <IconButton size="sm" label={`Play a sample of ${m.name || m.id}`} icon={hearing === `${p.name}|${m.id}|${voice}` ? <Spinner size={12} /> : <SpeakerHigh size={14} />} onClick={hear} />}
        {m.added && !users.length && (
          <IconButton
            size="sm"
            label={`Remove ${m.name || m.id}`}
            icon={<Trash size={14} />}
            onClick={() => saveProvider(p.name, { models: (providerOf(draft.get().base, p.name)?.models || []).filter((x: any) => x.kind !== kind || x.id !== m.id) })}
          />
        )}
      </div>
      {kind === 'tts' && <ModelVoices p={p} m={m} />}
      {error && (
        <p className="text-xs text-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** The voices agents can pick for a TTS model: play, remove, add (from the provider's list when it has one). */
function ModelVoices({ p, m }: { p: any; m: ModelRow }) {
  const { base, cfg } = useSettings();
  const hearing = useHearing();
  const [text, setText] = useState('');
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const now = modelVoices(base, cfg, p.name, m.id);
  const save = (voices: string[]) => saveProvider(p.name, { models: withVoices(draft.get().base, p.name, m.id, voices) }, draft.get().cfg?.voice_info ? { voice_info: draft.get().cfg.voice_info } : {});
  const hear = async (v: string) => {
    setError(null);
    const e = await hearVoice(p.name, m.id, v);
    if (e) setError(e);
  };
  return (
    <div className="grid gap-1.5 border-t border-hairline pt-2">
      <span className="text-xs text-muted">Voices agents can pick</span>
      <ul className="flex flex-wrap gap-1.5" aria-label={`Voices of ${m.name || m.id}`}>
        {now.map((v) => (
          <li key={v} className="inline-flex h-7 max-w-full items-center gap-0.5 rounded-full bg-surface-2 pl-1 pr-1 text-[13px] text-ink-2">
            <button type="button" aria-label={`Hear ${voiceName(cfg, p.name, v)}`} onClick={() => hear(v)} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink">
              {hearing === `${p.name}|${m.id}|${v}` ? <Spinner size={10} /> : <Play size={11} weight="fill" />}
            </button>
            <span className="truncate px-1">{voiceName(cfg, p.name, v)}</span>
            {now.length > 1 && (
              <button type="button" aria-label={`Remove ${voiceName(cfg, p.name, v)}`} onClick={() => save(now.filter((x) => x !== v))} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink">
                <X size={12} />
              </button>
            )}
          </li>
        ))}
        {!now.length && <li className="text-xs text-muted">None yet.</li>}
      </ul>
      {p.has_voices ? (
        <Button size="sm" className="justify-self-start" icon={<Plus size={14} />} onClick={() => setPicking(true)}>
          Add voice
        </Button>
      ) : (
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            const t = text.trim();
            if (t && !now.includes(t) && save([...now, t])) setText('');
          }}
        >
          <Input aria-label={`New voice for ${m.name || m.id}`} spellCheck={false} placeholder="Voice ID" value={text} onChange={(e) => setText(e.target.value)} className="h-8" />
          <Button type="submit" size="sm" icon={<Plus size={14} />} disabled={!text.trim()}>
            Add
          </Button>
        </form>
      )}
      {error && (
        <p className="text-xs text-error" role="alert">
          {error}
        </p>
      )}
      {picking && (
        <VoicePicker
          provider={p.name}
          model={m.id}
          onClose={() => setPicking(false)}
          onPick={(v, info) => {
            if (info) draft.edit((c) => rememberVoice(c, p.name, info));
            if (!now.includes(v)) save([...now, v]);
          }}
        />
      )}
    </div>
  );
}

// ── A new provider: the setup agent finds how to reach it, tries it and saves it ──

const BLANK = { name: '', base_url: '', api_key: '', docs_url: '', list_url: '', notes: '', tasks: [] as string[] };

/** The setup form, its steps so far, and how it ended. */
export interface SetupState {
  form: typeof BLANK;
  steps: SetupStep[];
  replace?: boolean;
  busy?: boolean;
  result?: { ok: boolean; say: string; provider?: string } | null;
}

/** Why the setup form can't be sent, or null. */
export function setupError(s: SetupState): string | null {
  const f = s.form;
  if (!s.replace && !f.name.trim()) return 'Give it a name';
  if (!/^https?:\/\//.test(f.base_url.trim())) return 'The API address starts with https://';
  if (!s.replace && !f.api_key.trim()) return 'Paste its secret';
  return null;
}

const STEP_ICON: Record<string, ReactNode> = { try: <Play size={14} />, finish: <CheckCircle size={14} />, http: <Plug size={14} />, ws: <Plug size={14} />, docs: <MagnifyingGlass size={14} /> };

function Setup({ state, setState, onOpen }: { state: SetupState | null; setState: (fn: (s: SetupState | null) => SetupState | null) => void; onOpen: (name: string) => void }) {
  const s: SetupState = state ?? { form: BLANK, steps: [] };
  const f = s.form;
  const [error, setError] = useState<string | null>(null);
  const set = (k: keyof typeof BLANK, v: any) => setState((x) => ({ ...(x ?? { steps: [] }), form: { ...(x?.form ?? BLANK), [k]: v } }));
  const go = async () => {
    const e = setupError(s);
    if (e) return setError(e);
    setError(null);
    setState(() => ({ ...s, busy: true, steps: [], result: null }));
    const d = await providerOp('setup', { ...f, name: f.name.trim(), base_url: f.base_url.trim(), replace: !!s.replace }, (step) => setState((x) => (x ? { ...x, steps: [...x.steps, step] } : x)), 15 * 60_000);
    setState((x) => (x ? { ...x, busy: false, result: { ok: d.ok, say: d.say || d.error || '', provider: d.provider } } : x));
    if (d.ok && d.provider) connection.notify(`${secretTitle(d.provider)} is ready`, 'success');
  };
  const field = (k: keyof typeof BLANK, label: string, type: string, placeholder: string) => (
    <Field label={label}>{(p) => <Input {...p} type={type} spellCheck={false} autoComplete={type === 'password' ? 'new-password' : 'off'} placeholder={placeholder} value={f[k] as string} disabled={s.busy} onChange={(e) => set(k, e.target.value)} />}</Field>
  );
  return (
    <div className="grid gap-4">
      <div className="flex items-center gap-3">
        <Logo name="new" icon={<Sparkle size={16} />} />
        <div className="min-w-0">
          <h3 className="text-[15px] font-medium text-ink">{s.replace ? `Set up ${secretTitle(f.name)} again` : 'Add a provider'}</h3>
          <p className="text-xs text-muted">Give its address and secret. VESPER finds how to reach its models, tries them with a short sample, and saves what works.</p>
        </div>
      </div>
      <form
        className="grid gap-3 sm:grid-cols-2"
        onSubmit={(e) => {
          e.preventDefault();
          void go();
        }}
      >
        {!s.replace && field('name', 'Name', 'text', 'Acme AI')}
        {field('base_url', 'API address', 'url', 'https://api.acme.ai/v1')}
        {field('api_key', 'Secret', 'password', s.replace ? 'Leave empty to keep the saved one' : 'Paste it here')}
        {field('docs_url', 'Documentation link (optional)', 'url', 'https://docs.acme.ai/api')}
        {field('list_url', 'Model list address (optional)', 'url', 'https://api.acme.ai/v1/models')}
        <fieldset className="grid gap-1.5 sm:col-span-2">
          <legend className="mb-1.5 text-[13px] font-medium text-ink-2">What it is for (optional)</legend>
          <div className="flex flex-wrap gap-1.5">
            {(['llm', 'stt', 'tts', 'judge'] as ModelKind[]).map((t) => {
              const on = f.tasks.includes(t);
              return (
                <button
                  key={t}
                  type="button"
                  aria-pressed={on}
                  disabled={s.busy}
                  onClick={() => set('tasks', on ? f.tasks.filter((x) => x !== t) : [...f.tasks, t])}
                  className={cn('inline-flex h-8 items-center rounded-full border px-3 text-[13px] font-medium transition-colors disabled:opacity-60', on ? 'border-ink-2 bg-ink-2 text-canvas' : 'border-hairline-strong text-ink-2 hover:bg-surface-2')}
                >
                  {MODEL_TYPES[t].title}
                </button>
              );
            })}
          </div>
        </fieldset>
        <Field label="Anything VESPER should know (optional)" className="sm:col-span-2">
          {(p) => <Textarea {...p} rows={2} placeholder="e.g. use the streaming endpoints; the voice is called Nova" value={f.notes} disabled={s.busy} onChange={(e) => set('notes', e.target.value)} />}
        </Field>
        <div className="flex flex-wrap items-center gap-3 sm:col-span-2">
          <Button type="submit" variant="primary" icon={<MagicWand size={14} />} loading={s.busy}>
            {s.busy ? 'Setting up…' : 'Set up'}
          </Button>
          {error && (
            <p className="text-xs text-error" role="alert">
              {error}
            </p>
          )}
        </div>
      </form>
      {(s.steps.length > 0 || s.busy || s.result) && (
        <ol className="grid gap-1.5" aria-label="What the setup agent did">
          {s.steps.map((st, i) => (
            <li key={i} className={cn('grid gap-1 rounded-xl border px-3 py-2', st.failed ? 'border-[color-mix(in_srgb,var(--error)_35%,var(--hairline))]' : 'border-hairline')}>
              <span className={cn('flex items-start gap-2 text-[13px]', st.failed ? 'text-error' : 'text-ink-2')}>
                <span className="mt-0.5 shrink-0" aria-hidden>
                  {st.failed ? <WarningCircle size={14} /> : STEP_ICON[st.action] ?? <Sparkle size={14} />}
                </span>
                {st.say || st.action}
              </span>
              <details className="text-xs text-muted">
                <summary className="cursor-pointer">{st.failed ? 'What went wrong' : 'Details'}</summary>
                <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all font-mono text-[11.5px]">{st.result}</pre>
              </details>
            </li>
          ))}
          {s.busy && (
            <li className="flex items-center gap-2 rounded-xl border border-hairline px-3 py-2 text-[13px] text-muted">
              <Spinner size={12} /> Working on it…
            </li>
          )}
          {s.result && (
            <li className={cn('flex flex-wrap items-center gap-2 rounded-xl border px-3 py-2 text-[13px]', s.result.ok ? 'border-hairline text-success' : 'border-[color-mix(in_srgb,var(--error)_35%,var(--hairline))] text-error')} role="status">
              {s.result.ok ? <CheckCircle size={14} aria-hidden /> : <WarningCircle size={14} aria-hidden />}
              <span className="min-w-0 flex-1">{s.result.say}</span>
              {s.result.ok && s.result.provider && (
                <Button size="sm" onClick={() => onOpen(s.result!.provider!)}>
                  {`Open ${secretTitle(s.result.provider)}`}
                </Button>
              )}
            </li>
          )}
        </ol>
      )}
    </div>
  );
}
