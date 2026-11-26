import { act, fireEvent, render, screen, within } from '@testing-library/react';
import fixture from './settings.fixture.json';
import voiceFixture from './voice.fixture.json';
import { connection } from '../../lib/connection';
import { applySettings, changedSections, clone, draft, editProvider, getPath, isDefault, savePayload, setPath } from './draft';
import { guides } from './sections/Interop';
import { isE164, phoneErrors } from './sections/Phone';
import { peerErrors, schemaError, toolErrors } from './sections/Tools';
import SettingsPage from './SettingsPage';

const base = () => clone(fixture as any);

describe('the settings draft', () => {
  it('knows which sections changed, and the typed secrets', () => {
    const b = base();
    const c = clone(b);
    expect(changedSections(b, c)).toEqual([]);
    c.judge.nudges.push('Hello?');
    c.telephony.twilio.auth_token = 'secret';
    editProvider(c, b, 'openrouter', 'api_key', ' sk-or-1 ');
    expect(changedSections(b, c)).toEqual(['judge', 'telephony', 'provider_edits']);
    expect(c.provider_edits).toEqual({ openrouter: { api_key: 'sk-or-1' } });
  });

  it('drops a provider edit that changes nothing (an empty key keeps the saved one)', () => {
    const b = base();
    const c = clone(b);
    editProvider(c, b, 'openrouter', 'api_key', 'x');
    editProvider(c, b, 'openrouter', 'api_key', '  ');
    expect(c.provider_edits).toBeUndefined();
    editProvider(c, b, 'openrouter', 'base_url', b.providers.find((p: any) => p.name === 'openrouter').base_url);
    expect(c.provider_edits).toBeUndefined();
  });

  it('saves every section as edited, and secrets only when typed', () => {
    const c = base();
    const p = savePayload(c);
    expect(Object.keys(p)).toEqual(['blueprint', 'context', 'vad', 'stt', 'judge', 'llm', 'tts', 'cache', 'fillers', 'tools', 'mcp_servers', 'modules', 'flows', 'insight', 'interop', 'telephony', 'agents', 'voice_info']);
    expect(p).not.toHaveProperty('provider_edits');
    expect(p).not.toHaveProperty('defaults');
    c.provider_edits = { groq: { api_key: 'k' } };
    expect(savePayload(c).provider_edits).toEqual({ groq: { api_key: 'k' } });
  });

  it('follows new settings when clean, keeps edits otherwise, and starts over after a save', () => {
    const b = base();
    const next = clone(b);
    next.llm.temperature = 0.2;
    const clean = applySettings({ base: b, cfg: clone(b), saving: false, version: 0 }, next);
    expect(clean.state.cfg.llm.temperature).toBe(0.2);
    expect(clean.saved).toBe(false);

    const edited = clone(b);
    edited.context.system_instruction = 'Be brief.';
    const kept = applySettings({ base: b, cfg: edited, saving: false, version: 0 }, next);
    expect(kept.state.cfg.context.system_instruction).toBe('Be brief.');
    expect(kept.state.cfg.llm.temperature).toBe(b.llm.temperature);

    const quick = applySettings({ base: b, cfg: edited, saving: false, version: 0 }, next, true);
    expect(quick.state.cfg.context.system_instruction).toBe('Be brief.');
    expect(quick.state.cfg.llm.temperature).toBe(0.2);

    const saved = applySettings({ base: b, cfg: edited, saving: true, version: 0 }, next);
    expect(saved.saved).toBe(true);
    expect(saved.state.cfg.context.system_instruction).toBe(b.context.system_instruction);
  });

  it('reads and writes paths, and compares with the defaults', () => {
    const b = base();
    const c = clone(b);
    expect(isDefault(b, c, 'blueprint.silence_timeout_ms')).toBe(true);
    setPath(c, 'blueprint.silence_timeout_ms', 1500);
    expect(getPath(c, 'blueprint.silence_timeout_ms')).toBe(1500);
    expect(isDefault(b, c, 'blueprint.silence_timeout_ms')).toBe(false);
  });
});

describe('field checks', () => {
  it('checks a tool’s JSON Schema and fields', () => {
    expect(schemaError('{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}')).toBeNull();
    expect(schemaError('{nope')).toMatch(/^Not valid JSON/);
    expect(schemaError('{"type":"string"}')).toBe('The arguments must be an object: "type": "object"');
    expect(schemaError('{"type":"object","properties":{},"required":["x"]}')).toBe('"required" must list names from "properties"');
    const t = { name: 'get weather', description: '', url: 'ftp://x', parameters: '{}', method: 'GET' };
    expect(Object.keys(toolErrors(t, [t], 0))).toEqual(['name', 'description', 'url', 'parameters']);
    const p = { name: 'cal', url: 'https://a.example/a2a', description: 'Bookings' };
    expect(peerErrors(p, [p, p], 1)).toEqual({ name: 'Another agent has this name' });
  });

  it('checks phone numbers and the Twilio account as vesperd does', () => {
    expect(isE164('+14155550123')).toBe(true);
    expect(isE164('+0123456789')).toBe(false);
    expect(isE164('4155550123')).toBe(false);
    const t = { provider: 'twilio', public_url: 'http://x', twilio: { account_sid: 'AC123', auth_token: '', from_number: '+1415' } };
    expect(Object.keys(phoneErrors(t, false))).toEqual(['account_sid', 'auth_token', 'from_number', 'public_url']);
    expect(phoneErrors({ ...t, provider: '' }, false)).toEqual({});
  });

  it('fills the connection guides with the base URL and token', () => {
    const g = guides('https://host/u/sam', 'vsp_1');
    expect(g.claude).toBe('claude mcp add --transport http vesper https://host/u/sam/mcp --header "Authorization: Bearer vsp_1"');
    expect(JSON.parse(g.json)).toEqual({ mcpServers: { vesper: { type: 'http', url: 'https://host/u/sam/mcp', headers: { Authorization: 'Bearer vsp_1' } } } });
    expect(JSON.parse(g.stdio).mcpServers.vesper).toEqual({ command: 'npx', args: ['-y', 'mcp-remote', 'https://host/u/sam/mcp', '--header', 'Authorization: Bearer vsp_1'] });
    expect(g.codex).toContain('[mcp_servers.vesper]');
    expect(g.card).toBe('https://host/u/sam/.well-known/agent-card.json');
  });
});

describe('the Settings page', () => {
  beforeEach(() => {
    act(() => {
      draft._reset({ base: base(), cfg: base() });
      connection.handle({ kind: 'voice', voice: voiceFixture } as any);
    });
  });
  afterEach(() => vi.restoreAllMocks());

  it('shows both sides’ fillers together, and saves an added nudge', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    render(<SettingsPage parts={['voices']} />);
    const fillers = screen.getByRole('region', { name: 'You say' });
    const vesper = screen.getByRole('region', { name: 'VESPER says' });
    expect(fillers.parentElement).toBe(vesper.parentElement);
    expect(within(vesper).getByRole('list', { name: 'Backchannels' })).toHaveTextContent('Mm-hmm.');
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).toBeNull();

    const input = within(vesper).getByRole('textbox', { name: 'Nudges' });
    fireEvent.change(input, { target: { value: 'Hello there?' } });
    fireEvent.submit(input.closest('form')!);
    const bar = await screen.findByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('System 1');

    fireEvent.click(within(bar).getByRole('button', { name: /Save/ }));
    expect(send).toHaveBeenCalledTimes(1);
    const cmd = send.mock.calls[0][0] as any;
    expect(cmd.op).toBe('save_settings');
    expect(cmd.settings.judge.nudges.at(-1)).toBe('Hello there?');
    expect(cmd.settings).not.toHaveProperty('provider_edits');
  });

  it('discards the draft', async () => {
    render(<SettingsPage parts={['pipeline']} />);
    act(() => draft.setAt('blueprint.silence_timeout_ms', 2500));
    const bar = await screen.findByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('Pipeline');
    fireEvent.click(within(bar).getByRole('button', { name: 'Discard' }));
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).toBeNull();
  });

  it('opens on the section in the address, with a select for small screens', () => {
    render(<SettingsPage parts={['interop']} />);
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('Agent access');
    expect(screen.getByLabelText('Settings section')).toHaveValue('interop');
  });
});
