import { act, fireEvent, render, screen, within } from '@testing-library/react';
import fixture from '../../settings.fixture.json';
import { connection } from '../../../../lib/connection';
import { changedSections, clone, draft, savePayload, serverPayload } from '../../draft';
import ToolsSection from '../Tools';
import { codeLines } from './CodeEditor';
import { claudeLine, mcpUrl } from './CodingAgent';
import { newTool, paramsFrom, paramsOf, paramsTo, serverErrors, switchKind, toolErrors, withServerTools } from './model';
import { applyAgent, chatMessages, testSummary, toolOp, tools } from './store';

const base = () => {
  const b = clone(fixture as any);
  b.tools = [{ enabled: true, kind: 'http', name: 'weather', description: 'The weather', parameters: '{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}', url: 'https://example.com/w', method: 'GET', bearer_token: '', has_token: true, background: false, on_done: '' }];
  b.mcp_servers = [{ enabled: true, name: 'files', url: 'https://mcp.example.com/mcp', token: '', command: '', args: [], env: [], has_token: true, has_env: false }];
  b.mcp_token = 'vsp_tok';
  return b;
};

afterEach(() => {
  vi.restoreAllMocks();
  act(() => tools._reset());
});

describe('tool arguments', () => {
  it('turn JSON Schema into rows and back', () => {
    const schema = {
      type: 'object',
      properties: {
        city: { type: 'string', description: 'The city' },
        days: { type: 'integer' },
        unit: { type: 'string', enum: ['c', 'f'] },
        tags: { type: 'array', items: { type: 'string' } },
        stops: { type: 'array', items: { type: 'object', properties: { at: { type: 'string' } }, required: ['at'] } },
        when: { type: 'object', properties: { from: { type: ['string', 'null'] } }, required: [] },
      },
      required: ['city', 'stops'],
    };
    const rows = paramsFrom(schema);
    expect(rows.map((p) => [p.name, p.type, p.required])).toEqual([
      ['city', 'string', true],
      ['days', 'integer', false],
      ['unit', 'enum', false],
      ['tags', 'array', false],
      ['stops', 'array', true],
      ['when', 'object', false],
    ]);
    expect(rows[3].item).toBe('string');
    expect(rows[4].fields?.[0]).toMatchObject({ name: 'at', type: 'string', required: true });
    expect(paramsTo(rows)).toEqual({ ...schema, properties: { ...schema.properties, when: { type: 'object', properties: { from: { type: 'string' } }, required: [] } } });
  });

  it('leave out rows without a name, and read a broken schema as none', () => {
    expect(paramsTo([{ name: '', type: 'string', description: '', required: true }])).toEqual({ type: 'object', properties: {}, required: [] });
    expect(paramsOf({ parameters: '{nope' })).toEqual([]);
  });
});

describe('tool kinds', () => {
  it('switch between API and code, keeping what both use', () => {
    const t = base().tools[0];
    const code = switchKind(t, 'code');
    expect(code).toMatchObject({ kind: 'code', name: 'weather', description: 'The weather', parameters: t.parameters, code: '', url: '', bearer_token: '' });
    expect(code.body).toContain('result');
    expect(code).not.toHaveProperty('has_token');
    const back = switchKind(code, 'http');
    expect(back).toMatchObject({ kind: 'http', name: 'weather', method: 'POST', url: '' });
    expect(switchKind(t, 'http')).toBe(t);
  });

  it('are checked as vesperd checks them', () => {
    const code = newTool('code', []);
    expect(toolErrors(code, [code], 0)).toEqual({});
    expect(toolErrors({ ...code, body: 'return 1' }, [code], 0)).toEqual({ body: 'The body must set result (what goes back)' });
    expect(toolErrors({ ...code, code: 'def run(args): pass' }, [code], 0)).toEqual({});
    const mcp = { kind: 'mcp', name: 'read', description: 'Reads', parameters: '{"type":"object"}', server: '', mcp_tool: 'read' };
    expect(Object.keys(toolErrors(mcp, [mcp], 0))).toEqual(['server']);
    expect(newTool('http', [{ name: 'new_api' }]).name).toBe('new_api_2');
  });

  it('switch from the tool page', () => {
    act(() => draft._reset({ base: base(), cfg: base() }));
    render(<ToolsSection parts={['tool', '0']} />);
    expect(screen.getByRole('textbox', { name: 'URL' })).toHaveValue('https://example.com/w');
    fireEvent.click(screen.getByRole('radio', { name: 'Code' }));
    expect(draft.get().cfg.tools[0].kind).toBe('code');
    expect(screen.queryByRole('textbox', { name: 'URL' })).toBeNull();
    expect(screen.getByRole('textbox', { name: /Inside run/ })).toHaveValue('result = undefined;');
  });

  it('edit arguments as rows, saved as JSON Schema', () => {
    act(() => draft._reset({ base: base(), cfg: base() }));
    render(<ToolsSection parts={['tool', '0']} />);
    fireEvent.click(screen.getByRole('button', { name: 'Add an argument' }));
    expect(JSON.parse(draft.get().cfg.tools[0].parameters)).toEqual({ type: 'object', properties: { city: { type: 'string' }, arg_2: { type: 'string' } }, required: ['city', 'arg_2'] });
    const names = screen.getAllByRole('textbox', { name: 'Argument name' });
    fireEvent.change(names[1], { target: { value: 'days' } });
    fireEvent.blur(names[1]);
    fireEvent.change(screen.getByRole('combobox', { name: 'Type of days' }), { target: { value: 'integer' } });
    expect(JSON.parse(draft.get().cfg.tools[0].parameters).properties.days).toEqual({ type: 'integer' });
  });

  it('places the code parts at their lines in the file vesperd runs', () => {
    expect(codeLines('', 'a\nb\nc\n', 'x\ny')).toEqual({ layoutStart: 1, bodyStart: 4, returnStart: 6 });
    expect(codeLines('import x;\n', 'a\n', 'x')).toEqual({ layoutStart: 3, bodyStart: 4, returnStart: 5 });
  });
});

describe('MCP servers', () => {
  it('save without their secrets, keeping the saved ones', () => {
    const b = base();
    const c = clone(b);
    expect(changedSections(b, c)).toEqual([]);
    c.mcp_servers[0].url = 'https://other.example.com/mcp';
    expect(changedSections(b, c)).toContain('mcp_servers');
    const sent = savePayload(c).mcp_servers as any[];
    expect(sent[0]).toEqual({ enabled: true, name: 'files', url: 'https://other.example.com/mcp', token: '', command: '', args: [], env: [] });
    expect(serverPayload({ name: 'x', token: ' t ', has_token: true, has_env: true })).toEqual({ name: 'x', token: 't', env: [] });
  });

  it('are checked, and their tools follow a refresh', () => {
    expect(serverErrors({ name: 'a', url: '', command: '' }, [], 0)).toEqual({ where: 'Give its URL, or the command that starts it' });
    expect(serverErrors({ name: 'a', url: 'https://x', command: 'npx' }, [], 0)).toEqual({ where: 'A URL (remote) or a command (local), not both' });
    expect(serverErrors({ name: 'a b', url: 'ftp://x', command: '' }, [], 0)).toEqual({ name: 'A name is 1 to 40 letters, digits, _ or -', url: 'The URL must start with https:// (or http://)' });
    const old = [{ kind: 'mcp', server: 'files', name: 'read', enabled: false }, { kind: 'mcp', server: 'files', name: 'gone' }, { name: 'weather' }];
    const now = withServerTools(old, 'files', [{ kind: 'mcp', server: 'files', name: 'read', parameters: { type: 'object' } }, { kind: 'mcp', server: 'files', name: 'write', parameters: {} }]);
    expect(now.map((t) => [t.name, t.enabled])).toEqual([
      ['weather', undefined],
      ['read', false],
      ['write', true],
    ]);
    expect(now[1].parameters).toBe('{"type":"object"}');
  });

  it('rename with their tools, from the server page', () => {
    const b = base();
    b.tools.push({ kind: 'mcp', name: 'files_read', server: 'files', mcp_tool: 'read', description: 'Reads', parameters: '{"type":"object"}', enabled: true });
    act(() => draft._reset({ base: b, cfg: clone(b) }));
    render(<ToolsSection parts={['server', '0']} />);
    expect(screen.getByLabelText('Access token')).toHaveAttribute('placeholder', '••••••••••••••••');
    const name = screen.getByRole('textbox', { name: 'Server name' });
    fireEvent.change(name, { target: { value: 'docs' } });
    fireEvent.blur(name);
    expect(draft.get().cfg.mcp_servers[0].name).toBe('docs');
    expect(draft.get().cfg.tools[1].server).toBe('docs');
    expect(screen.getByRole('region', { name: 'Its tools' })).toHaveTextContent('read');
  });
});

describe('the tool agent', () => {
  it('sends the chat, shows each step, and the reply', () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    expect(tools.ask('Make a weather tool')).toBe(true);
    const cmd = send.mock.calls[0][0] as any;
    expect(cmd).toMatchObject({ op: 'agent_message', messages: [{ role: 'user', content: 'Make a weather tool' }] });
    expect(tools.ask('Again')).toBe(false);
    act(() => {
      connection.handle({ kind: 'agent', agent: { id: 'someone-else', done: true, reply: 'no' } } as any);
      connection.handle({ kind: 'agent', agent: { id: cmd.id, step: { say: 'Testing it', action: 'test_tool', input: { tool: { name: 'weather' } }, result: 'Sunny', failed: false } } } as any);
      connection.handle({ kind: 'agent', agent: { id: cmd.id, done: true, reply: 'Saved weather.' } } as any);
    });
    const s = tools.get();
    expect(s.live).toBeNull();
    expect(s.chat).toEqual([
      { kind: 'you', text: 'Make a weather tool' },
      { kind: 'step', say: 'Testing it', action: 'test_tool', name: 'weather', result: 'Sunny', failed: false },
      { kind: 'agent', text: 'Saved weather.', error: false },
    ]);
    expect(chatMessages(s.chat)).toEqual([
      { role: 'user', content: 'Make a weather tool' },
      { role: 'assistant', content: 'Saved weather.' },
    ]);
    expect(tools.ask('Thanks')).toBe(true);
    expect((send.mock.calls[1][0] as any).messages).toHaveLength(3);
  });

  it('shows an error as the reply', () => {
    const s = applyAgent({ tests: {}, writing: {}, chat: [], live: 'a1', version: 0 }, { id: 'a1', done: true, error: 'No LLM' });
    expect(s.chat).toEqual([{ kind: 'agent', text: 'No LLM', error: true }]);
  });

  it('chats from its tab', () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    act(() => draft._reset({ base: base(), cfg: base() }));
    render(<ToolsSection parts={['agent']} />);
    const box = screen.getByRole('textbox', { name: 'Message to the tool agent' });
    fireEvent.change(box, { target: { value: 'Which tools do I have?' } });
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(send).toHaveBeenCalledWith(expect.objectContaining({ op: 'agent_message' }));
    expect(within(screen.getByRole('log')).getByText('Which tools do I have?')).toBeInTheDocument();
    expect(screen.getByText(/Working/)).toBeInTheDocument();
  });

  it('answers tool actions by id, and keeps test cases written by vesperd', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    const p = toolOp('list_tools', {});
    const id = (send.mock.calls[0][0] as any).id;
    act(() => connection.handle({ kind: 'agent', agent: { id, tool_op: true, text: '[]', failed: false } } as any));
    await expect(p).resolves.toEqual({ text: '[]', failed: false });

    act(() => connection.handle({ kind: 'agent', agent: { tests: 'weather', writing: true } } as any));
    expect(tools.get().writing).toEqual({ weather: true });
    expect(testSummary(tools.get().tests.weather, true).text).toBe('Writing tests…');
    act(() => connection.handle({ kind: 'agent', agent: { tests: 'weather', cases: [{ why: 'a city', args: { city: 'Oslo' }, output: 'Sunny', status: 'passed' }] } } as any));
    expect(tools.get().writing).toEqual({});
    expect(testSummary(tools.get().tests.weather).text).toBe('1 passed');
  });
});

describe('connecting a coding agent', () => {
  it('gives the endpoint and the Claude Code line', () => {
    expect(mcpUrl('https://host/u/sam/')).toBe('https://host/u/sam/mcp');
    expect(claudeLine('https://host/u/sam/mcp', 'vsp_1')).toBe('claude mcp add --transport http vesper https://host/u/sam/mcp --header "Authorization: Bearer vsp_1"');
  });

  it('hides the token until asked', () => {
    act(() => draft._reset({ base: base(), cfg: base() }));
    render(<ToolsSection parts={['agent']} />);
    expect(screen.queryByText(/vsp_tok/)).toBeNull();
    fireEvent.click(screen.getAllByRole('button', { name: 'Show the token' })[1]);
    expect(screen.getByText(/claude mcp add --transport http vesper .*\/mcp --header "Authorization: Bearer vsp_tok"/)).toBeInTheDocument();
  });
});
