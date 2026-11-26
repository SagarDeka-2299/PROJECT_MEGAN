import { act, fireEvent, render, screen, within } from '@testing-library/react';
import fixture from '../../settings.fixture.json';
import { connection } from '../../../../lib/connection';
import { changedSections, clone, draft, savePayload } from '../../draft';
import SettingsPage from '../../SettingsPage';
import { addAgent, agentLangs, agentProblems, agentRules, duplicateAgent, removeAgent, ruleAdd, ruleMove, ruleProblem, ruleRemove, ruleSet, rulesOwn, setLangs, taskProviders, toolAdd, type Agent } from './model';

const base = () => clone(fixture as any);
const VOICE_B = '54a5170264694bfc8e9ad98df7bd89c3';

describe('agents', () => {
  it('adds one from the defaults, with what the account runs on and every tool turned on', () => {
    const b = base();
    const c = clone(b);
    c.tools = [{ name: 'crm', enabled: true }, { name: 'old', enabled: false }];
    const a = addAgent(b, c);
    expect(c.agents).toHaveLength(3);
    expect(a.name).toBe('Agent 3');
    expect(a.id).toMatch(/^agent-/);
    expect(a.system_instruction).toBe(b.defaults.agents[0].system_instruction);
    expect(a.routes).toEqual({ llm: b.task_routes.llm, stt: b.task_routes.stt, tts: b.task_routes.tts, s1_turn: b.task_routes.s1_turn, s1_answer: b.task_routes.s1_answer, s1_resume: b.task_routes.s1_resume });
    expect(a.tools).toEqual(['crm']);
    expect(addAgent(b, c).id).not.toBe(a.id);
    expect(changedSections(b, c)).toEqual(['tools', 'agents']);
  });

  it('duplicates one after itself, and keeps the last one from being removed', () => {
    const c = base();
    const copy = duplicateAgent(c, 'sales')!;
    expect(c.agents.map((a: Agent) => a.name)).toEqual(['VESPER', 'Sales desk', 'Sales desk copy']);
    expect(copy.id).not.toBe('sales');
    expect(copy.routes).toEqual(c.agents[1].routes);
    copy.routes!.llm[0].model = 'x';
    expect(c.agents[1].routes.llm[0].model).toBe('qwen/qwen3-32b');
    expect(duplicateAgent(c, 'nobody')).toBeNull();
    expect(removeAgent(c, 'sales')).toBe(true);
    expect(removeAgent(c, copy.id)).toBe(true);
    expect(removeAgent(c, 'vesper')).toBe(false);
    expect(c.agents).toHaveLength(1);
  });

  it('edits its rules: its own copy the first time, a new provider picks its model, fallbacks in order', () => {
    const b = base();
    const c = clone(b);
    const a: Agent = c.agents[0];
    delete a.routes!.llm;
    expect(agentRules(b, a, 'llm')).toEqual(b.task_routes.llm);
    expect(rulesOwn(b, a, 'llm')).not.toBe(b.task_routes.llm);

    ruleAdd(b, c, a, 'llm');
    expect(a.routes!.llm.map((r) => r.model)).toEqual([b.llm.model, 'qwen/qwen3-32b']);
    ruleSet(b, c, a, 'llm', 1, 'key', 'backup');
    expect(a.routes!.llm[1].key).toBe('backup');
    ruleSet(b, c, a, 'llm', 1, 'key', '');
    expect(a.routes!.llm[1]).not.toHaveProperty('key');

    ruleMove(b, a, 'llm', 1, 0);
    expect(a.routes!.llm[0].model).toBe('qwen/qwen3-32b');
    ruleRemove(b, a, 'llm', 0);
    ruleRemove(b, a, 'llm', 0);
    expect(a.routes!.llm).toHaveLength(1);

    // Speaking: a new model picks its first voice.
    ruleSet(b, c, a, 'tts', 0, 'voice', VOICE_B);
    expect(a.routes!.tts[0].voice).toBe(VOICE_B);
    ruleSet(b, c, a, 'tts', 0, 'model', 's2.1-pro-free');
    expect(a.routes!.tts[0].voice).toBe(b.tts.voice);
    ruleSet(b, c, a, 'stt', 0, 'provider', 'fish');
    expect(a.routes!.stt[0]).toEqual({ provider: 'fish', model: '', voice: '' });
  });

  it('offers only providers with a key, and says what vesperd would refuse', () => {
    const b = base();
    expect(taskProviders(b, b, 'llm')).toEqual(['openrouter']);
    expect(taskProviders(b, b, 'tts')).toEqual(['fish']);
    expect(ruleProblem(b, 'tts', { provider: 'fish', model: 's2.1-pro-free', voice: '' })).toBe('Choose a voice');
    expect(ruleProblem(b, 'llm', { provider: 'openrouter', model: 'm', voice: '', key: 'nope' })).toBe('openrouter has no key named nope');
    expect(ruleProblem(b, 'llm', { provider: 'nobody', model: 'm', voice: '' })).toMatch(/no provider/);
    expect(ruleProblem(b, 'llm', { provider: 'openrouter', model: 'm', voice: '', key: 'backup' })).toBeNull();
    const a = clone(b.agents[1]);
    a.name = ' ';
    a.flow = 'Missing';
    a.routes.stt = [{ provider: 'deepgram', model: '', voice: '' }];
    expect(agentProblems(b, b, a)).toEqual(['Give it a name', 'There is no call flow named Missing', 'Hearing, main: Choose a model']);
    expect(agentProblems(b, b, b.agents[1])).toEqual([]);
  });

  it('keeps its languages and tools', () => {
    const c = base();
    const a: Agent = c.agents[1];
    expect(agentLangs(c, a)).toEqual(['en-IN', 'hi-IN']);
    setLangs(a, ['as-IN']);
    expect(a.language).toBe('as-IN');
    setLangs(a, []);
    c.stt.language = 'bn-IN';
    expect(agentLangs(c, a)).toEqual(['bn-IN']);
    toolAdd(a, 'crm');
    toolAdd(a, 'crm');
    expect(a.tools).toEqual(['crm']);
  });

  it('is saved with the rest of the settings', () => {
    const c = base();
    addAgent(c, c);
    const p = savePayload(c) as any;
    expect(p.agents).toHaveLength(3);
    expect(p.agents[2].name).toBe('Agent 3');
  });
});

describe('the Agents page', () => {
  beforeEach(() => {
    act(() => draft._reset({ base: base(), cfg: base() }));
    history.replaceState(null, '', '#settings/agents');
  });
  afterEach(() => vi.restoreAllMocks());

  it('lists the agents, makes a new one and saves it', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    const { rerender } = render(<SettingsPage parts={['agents']} />);
    const list = screen.getByRole('list', { name: 'Agents' });
    expect(within(list).getByRole('button', { name: 'Open VESPER' })).toHaveTextContent('Calls talk to this one');
    expect(within(list).getByRole('button', { name: 'Open Sales desk' })).toHaveTextContent('Qwen3 32B');

    fireEvent.click(screen.getAllByRole('button', { name: /New agent/ })[0]);
    const id = draft.get().cfg.agents[2].id;
    expect(location.hash).toBe(`#settings/agents/${id}`);
    rerender(<SettingsPage parts={['agents', id]} />);
    expect(screen.getByRole('textbox', { name: 'Agent name' })).toHaveValue('Agent 3');
    const bar = await screen.findByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('Agents');
    fireEvent.click(within(bar).getByRole('button', { name: /Save/ }));
    const cmd = send.mock.calls[0][0] as any;
    expect(cmd.op).toBe('save_settings');
    expect(cmd.settings.agents.map((a: Agent) => a.name)).toEqual(['VESPER', 'Sales desk', 'Agent 3']);
  });

  it('edits an agent’s fallbacks on its Voice tab, and deletes it', () => {
    render(<SettingsPage parts={['agents', 'sales', 'voice']} />);
    expect(screen.getByRole('tab', { name: 'Voice' })).toHaveAttribute('aria-selected', 'true');
    const speaking = screen.getByRole('list', { name: 'Speaking: models in order' });
    expect(within(speaking).getByRole('combobox', { name: 'Voice' })).toHaveValue(VOICE_B);
    fireEvent.click(screen.getAllByRole('button', { name: 'Add a fallback' })[1]);
    expect(draft.get().cfg.agents[1].routes.tts).toHaveLength(2);
    expect(draft.get().cfg.agents[1].routes.tts[1].voice).toBe(VOICE_B);

    fireEvent.change(screen.getByRole('combobox', { name: 'Languages it listens for' }), { target: { value: 'as-IN' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add' }));
    expect(draft.get().cfg.agents[1].language).toBe('en-IN, hi-IN, as-IN');

    fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
    fireEvent.click(within(screen.getByRole('dialog', { hidden: true })).getByRole('button', { name: 'Delete', hidden: true }));
    expect(draft.get().cfg.agents.map((a: Agent) => a.id)).toEqual(['vesper']);
    expect(location.hash).toBe('#settings/agents');
  });

  it('picks its flow and tools, and edits a System 1 prompt', () => {
    const { rerender } = render(<SettingsPage parts={['agents', 'sales', 'flow']} />);
    fireEvent.click(screen.getByRole('radio', { name: /Example: book a demo/ }));
    expect(draft.get().cfg.agents[1].flow).toBe('Example: book a demo');

    rerender(<SettingsPage parts={['agents', 'sales', 's1']} />);
    const q = screen.getByRole('combobox', { name: 'The complete question' });
    fireEvent.change(q, { target: { value: 'Done?' } });
    expect(draft.get().cfg.agents[1].judge_prompts.complete).toBe('Done?');
    expect(draft.get().cfg.agents[0].judge_prompts.complete).not.toBe('Done?');
  });
});
