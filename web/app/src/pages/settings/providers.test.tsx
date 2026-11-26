import { act, fireEvent, render, screen, within } from '@testing-library/react';
import fixture from './settings.fixture.json';
import { connection } from '../../lib/connection';
import { clone, draft, editProvider, savePayload } from './draft';
import { forgetLists, keyInUse, keyNameError, keysEdit, modelUsers, modelVoices, onProviderFrame, providerInUse, providerOp, routesInUse, saveProvider, voicesInUse, withVoices } from './providers';
import { setupError } from './sections/Providers';
import { voiceMatches } from './VoicePicker';
import SettingsPage from './SettingsPage';

/** The fixture as vesperd sends it now: OpenRouter with a key, a backup key, a listed model; the account's routes. */
const base = () => {
  const b = clone(fixture as any);
  const or = b.providers.find((p: any) => p.name === 'openrouter');
  Object.assign(or, {
    has_key: true,
    ready: true,
    lists: true,
    has_voices: false,
    keys: ['backup'],
    models: [
      { id: 'acme/fast', kind: 'llm', name: 'Acme Fast', price: '', voice: '', first_ms: 300, streamed: true, note: '' },
      { id: 'acme/tts', kind: 'tts', name: 'Acme Voice', price: '', voice: 'nova', voices: ['nova', 'echo'], first_ms: 300, streamed: true, note: '' },
    ],
    connection: { api: '', extra: null, stt: [], tts: [], list: null, voices: null },
  });
  b.task_routes = { llm: [{ provider: 'openrouter', model: b.llm.model, voice: '' }], tts: [{ provider: 'fish', model: b.tts.model, voice: b.tts.voice }] };
  return b;
};

/** The last command sent, of `op`. */
const sent = (send: any, op: string) => send.mock.calls.map((c: any[]) => c[0]).filter((c: any) => c.op === op).at(-1);

describe('provider ops', () => {
  afterEach(() => vi.restoreAllMocks());

  it('hears the setup agent’s steps and resolves when done', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    const steps: any[] = [];
    const done = providerOp('setup', { name: 'acme' }, (s) => steps.push(s));
    const { id, action, args } = sent(send, 'provider_op');
    expect([action, args]).toEqual(['setup', { name: 'acme' }]);
    act(() => connection.handle({ kind: 'agent', agent: { id, provider_op: true, step: { say: 'Trying', action: 'try', result: 'ok', failed: false } } }));
    // Another op's frame, and a tool op's, are not this one's.
    expect(onProviderFrame({ id: 'other', provider_op: true, done: true })).toBe(false);
    expect(onProviderFrame({ id, tool_op: true, text: 'x' })).toBe(false);
    act(() => connection.handle({ kind: 'agent', agent: { id, provider_op: true, done: true, ok: true, say: 'acme is ready.', provider: 'acme' } }));
    await expect(done).resolves.toMatchObject({ ok: true, say: 'acme is ready.', provider: 'acme' });
    expect(steps).toEqual([{ say: 'Trying', action: 'try', result: 'ok', failed: false }]);
    // Done once: a repeat is nobody's.
    expect(onProviderFrame({ id, provider_op: true, done: true })).toBe(false);
  });

  it('says so when not connected', async () => {
    vi.spyOn(connection, 'send').mockReturnValue(false);
    await expect(providerOp('list_models', { provider: 'x', task: 'llm' })).resolves.toEqual({ ok: false, error: 'Not connected to vesperd' });
  });
});

describe('provider keys and models', () => {
  afterEach(() => vi.restoreAllMocks());

  it('sends saved keys by name alone: only a new key carries its secret', () => {
    const p = { keys: ['backup', 'work'] };
    expect(keysEdit(p, { name: ' Spare ', key: ' sk-2 ' })).toEqual([{ name: 'backup' }, { name: 'work' }, { name: 'Spare', key: 'sk-2' }]);
    expect(keysEdit(p, undefined, 'work')).toEqual([{ name: 'backup' }]);
    expect(keysEdit({}, undefined)).toEqual([]);
    expect(keyNameError(p, 'Main')).toMatch(/already/);
    expect(keyNameError(p, 'BACKUP')).toMatch(/already/);
    expect(keyNameError(p, ' ')).toBe('Give the key a name');
    expect(keyNameError(p, 'Spare')).toBeNull();
  });

  it('saves a provider edit at once with the typed key, then forgets the typed key', () => {
    const b = base();
    const c = clone(b);
    editProvider(c, b, 'openrouter', 'api_key', 'sk-new');
    act(() => draft._reset({ base: b, cfg: c }));
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    expect(saveProvider('openrouter', { keys: keysEdit(b.providers.find((p: any) => p.name === 'openrouter'), { name: 'Spare', key: 'k2' }) })).toBe(true);
    expect(sent(send, 'save_settings').settings).toEqual({ provider_edits: { openrouter: { api_key: 'sk-new', keys: [{ name: 'backup' }, { name: 'Spare', key: 'k2' }] } } });
    expect(draft.get().cfg.provider_edits).toBeUndefined();
    // Secrets never come back in the draft, and a plain save carries none.
    expect(savePayload(draft.get().cfg)).not.toHaveProperty('provider_edits');
  });

  it('knows what is in use: the account’s routes and each agent’s rules', () => {
    const c = base();
    c.llm.fallbacks = [{ provider: 'openrouter', model: 'acme/fast', voice: '', key: 'backup' }];
    c.agents = [{ id: 'a', name: 'Desk', routes: { tts: [{ provider: 'groq', model: 'g-tts', voice: 'v1' }] } }];
    expect(routesInUse(c).map((r) => `${r.who}:${r.kind}:${r.provider}`)).toContain('Desk:tts:groq');
    expect(providerInUse(c, 'groq')).toBe(true);
    expect(providerInUse(c, 'together')).toBe(false);
    expect(keyInUse(c, 'openrouter', 'backup')).toBe(true);
    expect(keyInUse(c, 'openrouter', 'spare')).toBe(false);
    expect(modelUsers(c, 'openrouter', 'llm', 'acme/fast')).toEqual(['Account']);
  });

  it('keeps a TTS model’s voices, and makes a built-in model an added one to keep them', () => {
    const b = base();
    expect(modelVoices(b, b, 'openrouter', 'acme/tts')).toEqual(['nova', 'echo']);
    const models = withVoices(b, 'openrouter', 'acme/tts', ['echo']);
    expect(models.find((m: any) => m.id === 'acme/tts')).toMatchObject({ voices: ['echo'], voice: 'echo' });
    const fish = withVoices(b, 'fish', 's2.1-pro', ['v1', 'v2']);
    expect(fish.at(-1)).toMatchObject({ id: 's2.1-pro', kind: 'tts', name: 'S2.1 Pro', voice: 'v1', voices: ['v1', 'v2'] });
  });

  it('lists the voices agents speak with, once each', () => {
    const b = base();
    b.agents = b.agents?.filter((a: any) => a.name === 'VESPER'); // only the one on the account's voice
    const c = clone(b);
    expect(voicesInUse(b, c)).toEqual([{ provider: 'fish', model: b.tts.model, voice: b.tts.voice, agents: ['VESPER'] }]);
    c.agents = [
      { name: 'Desk', routes: { tts: [{ provider: 'openrouter', model: 'acme/tts', voice: 'nova' }] } },
      { name: 'Sales', routes: { tts: [{ provider: 'openrouter', model: 'acme/tts', voice: 'nova' }] } },
      { name: 'Plain' },
    ];
    expect(voicesInUse(b, c).map((v) => `${v.voice}:${v.agents.join('+')}`)).toEqual(['nova:Desk+Sales', `${b.tts.voice}:Plain`]);
  });

  it('finds voices by name or kind, in a language', () => {
    const v = (id: string, language: string, about = '') => ({ id, name: id, about, language, gender: '', accent: '' });
    const all = [v('Asha', 'hi-IN', 'warm'), v('Ben', 'en-US', 'calm'), v('Chitra', 'hi-IN', 'calm')];
    expect(voiceMatches(all, 'calm', '').map((x) => x.id)).toEqual(['Ben', 'Chitra']);
    expect(voiceMatches(all, 'calm', 'hi-IN').map((x) => x.id)).toEqual(['Chitra']);
  });

  it('checks the setup form', () => {
    const form = { name: '', base_url: 'ftp://x', api_key: '', docs_url: '', list_url: '', notes: '', tasks: [] };
    expect(setupError({ form, steps: [] })).toBe('Give it a name');
    expect(setupError({ form: { ...form, name: 'Acme' }, steps: [] })).toMatch(/https/);
    expect(setupError({ form: { ...form, name: 'Acme', base_url: 'https://a' }, steps: [] })).toBe('Paste its secret');
    expect(setupError({ form: { ...form, base_url: 'https://a' }, steps: [], replace: true })).toBeNull();
  });
});

describe('the Models section', () => {
  beforeEach(() => {
    act(() => draft._reset({ base: base(), cfg: base() }));
    forgetLists('openrouter');
  });
  afterEach(() => vi.restoreAllMocks());

  it('adds a fallback on a backup key, saved with the save bar', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    render(<SettingsPage parts={['models']} />);
    const add = screen.getByRole('combobox', { name: 'Add a LLM fallback' });
    const at = [...(add as HTMLSelectElement).options].findIndex((o) => o.text.startsWith('Acme Fast'));
    fireEvent.change(add, { target: { value: String(at - 1) } });
    expect(draft.get().cfg.llm.fallbacks).toEqual([{ provider: 'openrouter', model: 'acme/fast', voice: '' }]);
    fireEvent.change(screen.getByRole('combobox', { name: 'Key for fallback 1' }), { target: { value: 'backup' } });
    expect(draft.get().cfg.llm.fallbacks[0].key).toBe('backup');
    const bar = await screen.findByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('LLM');
    fireEvent.click(within(bar).getByRole('button', { name: /Save/ }));
    expect(sent(send, 'save_settings').settings.llm.fallbacks).toEqual([{ provider: 'openrouter', model: 'acme/fast', voice: '', key: 'backup' }]);
    // In use now: the backup key can't be removed.
    act(() => draft._reset({ base: { ...base(), llm: draft.get().cfg.llm }, cfg: clone({ ...base(), llm: draft.get().cfg.llm }) }));
    const keys = screen.getByRole('list', { name: 'OpenRouter keys' });
    expect(within(keys).queryByRole('button', { name: 'Remove' })).toBeNull();
    expect(keys).toHaveTextContent('In use');
  });

  it('adds a named key, sending only the new secret', () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    render(<SettingsPage parts={['models']} />);
    fireEvent.change(screen.getByRole('textbox', { name: 'New key name' }), { target: { value: 'Spare' } });
    fireEvent.change(screen.getByLabelText('New key'), { target: { value: 'sk-spare' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add key' }));
    expect(sent(send, 'save_settings').settings).toEqual({ provider_edits: { openrouter: { keys: [{ name: 'backup' }, { name: 'Spare', key: 'sk-spare' }] } } });
  });

  it('lists a provider’s models over provider_op and checks one before adding it', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    render(<SettingsPage parts={['models']} />);
    const ask = sent(send, 'provider_op');
    expect(ask).toMatchObject({ action: 'list_models', args: { provider: 'openrouter', task: 'llm' } });
    act(() => connection.handle({ kind: 'agent', agent: { id: ask.id, provider_op: true, done: true, ok: true, models: [{ id: 'acme/fast', name: 'Acme Fast', price: '', voices: [] }, { id: 'acme/new', name: 'Acme New', price: 'Free', voices: [] }] } }));
    const list = await screen.findByRole('list', { name: 'OpenRouter’s LLM models' });
    // Already added: not offered again.
    expect(list).not.toHaveTextContent('Acme Fast');
    fireEvent.click(within(list).getByRole('button', { name: 'Add Acme New' }));
    const check = sent(send, 'check_model');
    expect(check).toMatchObject({ provider: 'openrouter', model: { id: 'acme/new', kind: 'llm', name: 'Acme New', price: 'Free' } });
    expect(await within(list).findByText('Checking…')).toBeInTheDocument();
    await act(async () => connection.handle({ kind: 'checked', check: { id: check.id, ok: true, first_ms: 420, streamed: true } }));
    const save = sent(send, 'save_settings');
    expect(save.settings.provider_edits.openrouter.models.at(-1)).toMatchObject({ id: 'acme/new', kind: 'llm', first_ms: 420, streamed: true });
    expect(save.settings.provider_edits.openrouter).not.toHaveProperty('api_key');
  });

  it('gives a voice its own nudge, saved with the save bar, and plays a phrase in that voice', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    vi.stubGlobal('AudioContext', class { resume = () => Promise.resolve(); });
    render(<SettingsPage parts={['voices']} />);
    const b = base();
    const row = screen.getByRole('button', { name: new RegExp(b.tts.voice), expanded: false });
    fireEvent.click(row);
    const input = screen.getByRole('textbox', { name: 'New nudge' });
    fireEvent.change(input, { target: { value: 'Aru?' } });
    fireEvent.submit(input.closest('form')!);
    expect(draft.get().cfg.voice_info[`fish|${b.tts.voice}`].nudges).toEqual(['Aru?']);
    const bar = await screen.findByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('Voices');
    fireEvent.click(screen.getByRole('button', { name: 'Hear Aru?' }));
    expect(sent(send, 'check_model')).toMatchObject({ preview: true, text: 'Aru?', provider: 'fish', model: { id: b.tts.model, kind: 'tts', voice: b.tts.voice } });
    fireEvent.click(within(bar).getByRole('button', { name: /Save/ }));
    expect(sent(send, 'save_settings').settings.voice_info).toEqual({ [`fish|${b.tts.voice}`]: { name: b.tts.voice, nudges: ['Aru?'] } });
    vi.unstubAllGlobals();
  });
});
