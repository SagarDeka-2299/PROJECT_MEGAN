// `@variable` in a prompt: finding them, colouring them, and the picker that
// completes or swaps them (classic atSync, atToken, atOpenOn, atChoose,
// atInsert, drawBack). Pure: the PromptBox component wires it to a textarea.

export interface AtItem {
  name: string;
  about: string;
  /** Inserted as it is, in place of the `@` typed (a template's `{… ? … : …}`). */
  snippet?: string;
}

/** What counts as a known name (a Set will do). */
export interface Known {
  has(name: string): boolean;
}

/** A whole `@name` (dots allowed between parts), not inside a word or an e-mail address. */
const TOKEN = /(^|[^\p{L}\p{N}@])@([A-Za-z0-9_]+(?:\.[A-Za-z0-9_]+)*)/gu;

export interface Segment {
  text: string;
  /** Set on an `@name`: the name, and whether it is a known variable. */
  name?: string;
  known?: boolean;
}

/** The text cut into plain runs and `@name` tokens (for the coloured backdrop). */
export function segments(text: string, known: Known): Segment[] {
  const out: Segment[] = [];
  let last = 0;
  for (const m of text.matchAll(TOKEN)) {
    const start = (m.index ?? 0) + m[1].length;
    if (start > last) out.push({ text: text.slice(last, start) });
    out.push({ text: `@${m[2]}`, name: m[2], known: known.has(m[2]) });
    last = start + m[2].length + 1;
  }
  if (last < text.length) out.push({ text: text.slice(last) });
  return out;
}

/** The `@names` in the text that are not variables (sent as written), each once. */
export function unknownVars(text: string, known: Known): string[] {
  return [...new Set([...text.matchAll(TOKEN)].map((m) => m[2]).filter((x) => !known.has(x)))];
}

/** The `@name` being typed right before the caret: what is typed so far and where its `@` is. */
export function atTyping(text: string, caret: number): { query: string; start: number } | null {
  const found = text.slice(0, caret).match(/(?:^|[^\p{L}\p{N}@])@([A-Za-z0-9_.]*)$/u);
  return found ? { query: found[1], start: caret - found[1].length - 1 } : null;
}

/** The whole `@name` under the caret, if any. */
export function atToken(text: string, pos: number): { name: string; start: number; end: number } | null {
  for (const m of text.matchAll(TOKEN)) {
    const start = (m.index ?? 0) + m[1].length;
    const end = start + m[2].length + 1;
    if (pos >= start && pos <= end) return { name: m[2], start, end };
  }
  return null;
}

/** The variables whose names start with what is typed. */
export const atFilter = (items: AtItem[], query: string) => items.filter((x) => x.name.startsWith(query.toLowerCase()));

export interface AtOpen {
  /** Where the `@` is. */
  start: number;
  /** Opened on an existing variable (clicked): every variable is offered, to swap it for. */
  all?: boolean;
  /** Offering a value's fields and methods (typed `@name.`): the pick replaces the whole token. */
  member?: boolean;
}

/**
 * Picked `name` from the picker opened at `at`: inserts it (replacing what was
 * typed), or, on an existing known variable, makes it `name` everywhere in the
 * text. Returns the new text and where the caret goes.
 */
export function atChoose(text: string, caret: number, at: AtOpen, name: string, known: Known, snippet?: string): { text: string; caret: number } {
  if (snippet) return { text: text.slice(0, at.start) + snippet + text.slice(caret), caret: at.start + snippet.length };
  const token = atToken(text, at.start + 1);
  const insert = (start: number, end: number) => ({ text: text.slice(0, start) + `@${name}` + text.slice(end), caret: start + name.length + 1 });
  if (at.member) return insert(token?.start ?? at.start, Math.max(token?.end ?? 0, caret));
  if (!token) return insert(at.start, caret);
  if (!at.all && !known.has(token.name)) return insert(token.start, token.end); // still being typed
  const same = new RegExp(`(^|[^\\p{L}\\p{N}@])@${token.name.replace(/\./g, '\\.')}(?![A-Za-z0-9_]|\\.[A-Za-z0-9_])`, 'gu');
  const swap = (t: string) => t.replace(same, `$1@${name}`);
  return { text: swap(text), caret: swap(text.slice(0, token.start)).length + name.length + 1 };
}
