import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { atChoose } from '../../features/flows/at';
import { tplItems, tplKnown, tplLocals, tplMembers, tplScope } from '../../features/template/members';
import { previewParts } from '../../features/template/check';
import { connection } from '../../lib/connection';
import fixture from './settings.fixture.json';
import { clone, draft } from './draft';
import { addProperty, removeProperty, renameProperty, setKind, toggleOwn } from './modules';
import SettingsPage from './SettingsPage';

const base = () => clone(fixture as any);

describe('template suggestions', () => {
  const vars = [
    { name: 'menu', kind: 'list', value: '["tea", "cake"]' },
    { name: 'shop', kind: 'map', value: '{"city": "Oslo", "open": true}' },
    { name: 'company', kind: 'text', value: 'Acme' },
  ];
  const s = tplScope(base(), vars);

  it('offers the variables and the modules, and knows vesperd’s own names', () => {
    const names = tplItems(s).map((x) => x.name);
    expect(names).toEqual(expect.arrayContaining(['context', 'menu', 'company', 'voice', 'llm', 'now']));
    expect(tplKnown(s).has('charter')).toBe(true);
  });

  it('gives a module’s fields, then the methods of its type', () => {
    const voice = tplMembers(s, 'voice.').map((x) => x.name);
    expect(voice).toEqual(expect.arrayContaining(['voice.guide', 'voice.fillers', 'voice.to_string()']));
    expect(voice.indexOf('voice.guide')).toBeLessThan(voice.indexOf('voice.to_string()'));
    expect(tplMembers(s, 'voice.fillers.').map((x) => x.name)).toEqual(['voice.fillers.join(separator)', 'voice.fillers.for_each(i, item){ }', 'voice.fillers.to_string()', 'voice.fillers.or(fallback)']);
    expect(tplMembers(s, 'llm.model.up').map((x) => x.name)).toEqual(['llm.model.upper()']);
  });

  it('knows a variable’s type from its kind and value', () => {
    expect(tplMembers(s, 'menu.j').map((x) => x.name)).toEqual(['menu.join(separator)']);
    expect(tplMembers(s, 'shop.').map((x) => x.name).slice(0, 3)).toEqual(['shop.city', 'shop.open', 'shop.keys()']);
    expect(tplMembers(s, 'company.c').map((x) => x.name)).toEqual(['company.contains(part)']);
  });

  it('puts a member in place of what was typed, and a snippet in place of the @', () => {
    expect(atChoose('Hi @voice.gu there', 12, { start: 3, member: true }, 'voice.guide', new Set())).toEqual({ text: 'Hi @voice.guide there', caret: 15 });
    expect(atChoose('Say @', 5, { start: 4 }, 'if', new Set(), '{@condition ? then : else}').text).toBe('Say {@condition ? then : else}');
  });

  it('knows the names a loop makes, and marks what only a call fills', () => {
    expect([...tplLocals('@menu.for_each(i, item){ @item, }')]).toEqual(['i', 'item']);
    expect(previewParts('Hi @first_name!')).toEqual([{ text: 'Hi ' }, { text: '@first_name', later: true }, { text: '!' }]);
  });
});

describe('module edits', () => {
  it('adds, retypes and renames a property everywhere it is named', () => {
    const c = base();
    c.context.system_instruction = 'Be @voice.property_1. {@voice.property_1 ? x}';
    addProperty(c, 'voice');
    setKind(c, 'voice', 1, 'list');
    expect(c.modules.voice.properties[1]).toEqual({ name: 'property_1', kind: 'list', value: '[]' });
    toggleOwn(c, 'voice', 'property_1', 'm|v');
    expect(renameProperty(c, base(), 'voice', 1, 'Mood!')).toEqual({ count: 2 });
    expect(c.context.system_instruction).toBe('Be @voice.mood. {@voice.mood ? x}');
    expect(c.modules.voice.options['m|v']).toEqual({ mood: '[]' });
    expect(renameProperty(c, base(), 'voice', 1, 'gender').error).toBe('@voice.gender is taken');
  });

  it('keeps a property an option still sets', () => {
    const c = base();
    addProperty(c, 'llm');
    toggleOwn(c, 'llm', 'property_1', 'model-a');
    expect(removeProperty(c, 'llm', 1)).toBe('model-a sets @llm.property_1: clear it there first');
    toggleOwn(c, 'llm', 'property_1', 'model-a');
    expect(c.modules.llm.options).toEqual({});
    expect(removeProperty(c, 'llm', 1)).toBeNull();
    expect(c.modules.llm.properties.map((p: any) => p.name)).toEqual(['guide']);
  });
});

describe('the Prompts page', () => {
  beforeEach(() => {
    act(() => draft._reset({ base: base(), cfg: base() }));
  });
  afterEach(() => vi.restoreAllMocks());

  it('edits a module and saves it with the settings', async () => {
    const send = vi.spyOn(connection, 'send').mockReturnValue(true);
    render(<SettingsPage parts={['prompts']} />);
    const card = screen.getByRole('region', { name: 'Modules' });
    fireEvent.click(within(card).getByRole('tab', { name: '@llm' }));
    fireEvent.change(within(card).getByRole('combobox', { name: 'Value of @llm.guide' }), { target: { value: 'Answer in one line.' } });
    fireEvent.click(within(card).getByRole('button', { name: 'Property' }));
    expect(within(card).getByRole('textbox', { name: 'Name of @llm.property_1' })).toBeInTheDocument();
    const bar = await screen.findByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('Modules');
    fireEvent.click(within(bar).getByRole('button', { name: /Save/ }));
    const cmd = send.mock.calls.find((c) => (c[0] as any).op === 'save_settings')![0] as any;
    expect(cmd.settings.modules.llm.properties).toEqual([
      { name: 'guide', kind: 'text', value: 'Answer in one line.' },
      { name: 'property_1', kind: 'text', value: '' },
    ]);
  });

  it('suggests a module’s fields after a dot in the system prompt', () => {
    render(<SettingsPage parts={['prompts']} />);
    const box = screen.getByRole('combobox', { name: 'The system prompt' }) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: 'Hi @tts.', selectionStart: 8, selectionEnd: 8 } });
    const list = screen.getAllByRole('listbox', { name: 'Variables' }).find((l) => !l.hidden)!;
    expect(within(list).getAllByRole('option').map((o) => o.querySelector('b')?.textContent)).toEqual(expect.arrayContaining(['@tts.model', '@tts.guide', '@tts.keys()']));
  });
});
