import { fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { atChoose, atFilter, atToken, atTyping, segments, unknownVars } from './at';
import { PromptBox } from './PromptBox';

const known = new Set(['tools', 'tts_guide', 'context', 'first_name', 'person.age']);
const items = [...known].map((name) => ({ name, about: `about ${name}` }));

describe('@variable tokens', () => {
  it('cuts text into runs and tokens, marking unknown names', () => {
    expect(segments('Hi @first_name, see @nope.', known)).toEqual([{ text: 'Hi ' }, { text: '@first_name', name: 'first_name', known: true }, { text: ', see ' }, { text: '@nope', name: 'nope', known: false }, { text: '.' }]);
  });
  it('ignores e-mail addresses and keeps dotted paths whole', () => {
    expect(segments('mail me@example.com', known)).toEqual([{ text: 'mail me@example.com' }]);
    expect(segments('@person.age!', known)[0]).toEqual({ text: '@person.age', name: 'person.age', known: true });
    expect(unknownVars('@a @b @a @tools', known)).toEqual(['a', 'b']);
  });
  it('finds what is being typed and the token under the caret', () => {
    expect(atTyping('Say @fir', 8)).toEqual({ query: 'fir', start: 4 });
    expect(atTyping('Say first', 9)).toBeNull();
    expect(atToken('x @tools y', 4)).toEqual({ name: 'tools', start: 2, end: 8 });
    expect(atToken('x @tools y', 9)).toBeNull();
    expect(atFilter(items, 'T').map((x) => x.name)).toEqual(['tools', 'tts_guide']);
  });
  it('completes what is typed, or swaps a variable everywhere', () => {
    expect(atChoose('Say @fi now', 7, { start: 4 }, 'first_name', known)).toEqual({ text: 'Say @first_name now', caret: 15 });
    expect(atChoose('@tools and @tools.', 2, { start: 0, all: true }, 'context', known)).toEqual({ text: '@context and @context.', caret: 8 });
  });
});

function Harness({ initial = '' }: { initial?: string }) {
  const [v, setV] = useState(initial);
  return <PromptBox label="Prompt" value={v} onChange={setV} items={items} known={known} />;
}

describe('PromptBox', () => {
  it('colours variables and warns about unknown ones', () => {
    const { container } = render(<Harness initial="Use @tools and @nope" />);
    const marks = container.querySelectorAll('.promptback mark');
    expect([...marks].map((m) => [m.textContent, m.className])).toEqual([
      ['@tools', ''],
      ['@nope', 'bad'],
    ]);
    expect(screen.getByText('Not a variable, sent as written: @nope')).toBeInTheDocument();
  });
  it('offers variables after @ and inserts the one picked with Enter', () => {
    render(<Harness />);
    const box = screen.getByRole('combobox', { name: 'Prompt' }) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: 'Hello @t', selectionStart: 8, selectionEnd: 8 } });
    const options = screen.getAllByRole('option');
    expect(options.map((o) => o.querySelector('b')?.textContent)).toEqual(['@tools', '@tts_guide']);
    expect(box).toHaveAttribute('aria-expanded', 'true');
    fireEvent.keyDown(box, { key: 'ArrowDown' });
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(box.value).toBe('Hello @tts_guide');
    expect(box).toHaveAttribute('aria-expanded', 'false');
  });
  it('closes the picker with Escape', () => {
    render(<Harness />);
    const box = screen.getByRole('combobox', { name: 'Prompt' });
    fireEvent.change(box, { target: { value: '@c', selectionStart: 2, selectionEnd: 2 } });
    expect(screen.getByRole('listbox', { hidden: true })).toBeVisible();
    fireEvent.keyDown(box, { key: 'Escape' });
    expect(box).toHaveAttribute('aria-expanded', 'false');
  });
});
