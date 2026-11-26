import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { cn } from '../../components/ui';
import { atChoose, atFilter, atToken, atTyping, segments, unknownVars, type AtItem, type AtOpen, type Known } from './at';
import './flows.css';

interface Picker extends AtOpen {
  items: AtItem[];
  i: number;
}

/**
 * A prompt textarea with `@variables` coloured (unknown ones in red) and a
 * picker: typing `@` offers the variables that fit, clicking a variable offers
 * every one to swap it for (everywhere in the text). Arrow keys, Enter/Tab
 * and Escape drive the picker.
 *
 * `error`: shown under the box instead of the unknown-variable note (e.g. a
 * condition's type error). `strict`: names that are not variables are not
 * warned about (the caller checks them).
 *
 * Templates: `members` gives the suggestions after `@name.` (fields and
 * methods), `snippets` are offered right after `@`, and `known` may be any
 * test of a name (a module's field, a loop's variable).
 */
export function PromptBox({
  value,
  onChange,
  items,
  known,
  label,
  hint,
  error,
  rows = 4,
  placeholder,
  strict,
  disabled,
  className,
  textareaClassName,
  members,
  snippets,
  footer,
}: {
  value: string;
  onChange: (v: string) => void;
  items: AtItem[];
  known: Known;
  members?: (typed: string) => AtItem[];
  snippets?: AtItem[];
  /** Under the box, beside the hint (a preview). */
  footer?: ReactNode;
  label: ReactNode;
  hint?: ReactNode;
  error?: string | null;
  rows?: number;
  placeholder?: string;
  strict?: boolean;
  disabled?: boolean;
  className?: string;
  textareaClassName?: string;
}) {
  const id = useId();
  const ta = useRef<HTMLTextAreaElement>(null);
  const back = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const caretMark = useRef<HTMLSpanElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const [caret, setCaret] = useState<number | null>(null);
  const [picker, setPicker] = useState<Picker | null>(null);
  const [menuAt, setMenuAt] = useState({ left: 0, top: 0 });
  const pending = useRef<number | null>(null);

  // After a pick, put the caret where it belongs once React has written the value.
  useLayoutEffect(() => {
    if (pending.current != null && ta.current) {
      ta.current.setSelectionRange(pending.current, pending.current);
      pending.current = null;
    }
  });
  // The picker sits under the caret.
  useLayoutEffect(() => {
    if (!picker || !box.current || !caretMark.current) return;
    const b = box.current.getBoundingClientRect();
    const m = caretMark.current.getBoundingClientRect();
    const w = menu.current?.offsetWidth ?? 280;
    setMenuAt({ left: Math.max(0, Math.min(m.left - b.left, b.width - w)), top: m.bottom - b.top + 4 });
  }, [picker, caret, value]);
  useEffect(() => {
    if (back.current && ta.current) back.current.scrollTop = ta.current.scrollTop;
  });

  const sync = (el: HTMLTextAreaElement) => {
    const pos = el.selectionStart;
    setCaret(pos);
    const typing = atTyping(el.value, pos);
    if (!typing) return setPicker(null);
    const member = !!members && typing.query.includes('.');
    const list = member ? members(typing.query) : [...atFilter(items, typing.query), ...(snippets || []).filter((x) => !typing.query || x.name.startsWith(typing.query.toLowerCase()))];
    if (!list.length) return setPicker(null);
    setPicker((p) => ({ start: typing.start, member, items: list, i: Math.min(p?.i ?? 0, list.length - 1) }));
  };
  const clicked = (el: HTMLTextAreaElement) => {
    const on = el.selectionStart === el.selectionEnd && atToken(el.value, el.selectionStart);
    if (on) {
      setCaret(on.end);
      setPicker({ start: on.start, all: true, items, i: Math.max(0, items.findIndex((x) => x.name === on.name)) });
    } else sync(el);
  };
  const choose = (name: string) => {
    const el = ta.current;
    if (!el || !picker) return;
    const next = atChoose(el.value, el.selectionStart, picker, name, known, picker.items.find((x) => x.name === name)?.snippet);
    pending.current = next.caret;
    setCaret(next.caret);
    setPicker(null);
    onChange(next.text);
    el.focus();
  };

  const unknown = strict ? [] : unknownVars(value, known);
  const note = error || (unknown.length && !picker ? `Not a variable, sent as written: ${unknown.map((x) => '@' + x).join(', ')}` : null);
  const pos = caret ?? value.length;
  const draw = (text: string) =>
    segments(text, known).map((s, i) =>
      s.name ? (
        <mark key={i} className={s.known ? undefined : 'bad'}>
          {s.text}
        </mark>
      ) : (
        s.text
      ),
    );
  const menuId = `${id}-menu`;
  const hintId = `${id}-hint`;
  const noteId = `${id}-note`;

  return (
    <div className={cn('grid gap-1.5', className)}>
      <label htmlFor={id} className="text-[13px] font-medium text-ink-2">
        {label}
      </label>
      <div className="promptbox" ref={box}>
        <div className="promptback" ref={back} aria-hidden>
          {draw(value.slice(0, pos))}
          <span ref={caretMark} />
          {draw(value.slice(pos))}
          {'\n'}
        </div>
        <textarea
          ref={ta}
          id={id}
          rows={rows}
          value={value}
          placeholder={placeholder}
          disabled={disabled}
          spellCheck={false}
          role="combobox"
          aria-autocomplete="list"
          aria-expanded={!!picker}
          aria-controls={menuId}
          aria-activedescendant={picker ? `${menuId}-${picker.i}` : undefined}
          aria-describedby={[hint ? hintId : null, note ? noteId : null].filter(Boolean).join(' ') || undefined}
          aria-invalid={error ? true : undefined}
          className={textareaClassName}
          onChange={(e) => {
            onChange(e.target.value);
            sync(e.target);
          }}
          onClick={(e) => clicked(e.currentTarget)}
          onKeyDown={(e) => {
            if (!picker) return;
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault();
              setPicker({ ...picker, i: (picker.i + (e.key === 'ArrowDown' ? 1 : picker.items.length - 1)) % picker.items.length });
            } else if (e.key === 'Enter' || e.key === 'Tab') {
              e.preventDefault();
              choose(picker.items[picker.i].name);
            } else if (e.key === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              setPicker(null);
            }
          }}
          onKeyUp={(e) => {
            if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) sync(e.currentTarget);
          }}
          onScroll={(e) => {
            if (back.current) back.current.scrollTop = e.currentTarget.scrollTop;
          }}
          onBlur={() => setTimeout(() => setPicker(null), 150)}
        />
        <div
          ref={menu}
          id={menuId}
          role="listbox"
          aria-label="Variables"
          hidden={!picker}
          style={{ left: menuAt.left, top: menuAt.top }}
          className="absolute z-20 max-h-60 w-[min(340px,100%)] overflow-y-auto rounded-xl border border-hairline bg-surface p-1 shadow-lg"
        >
          {picker?.items.map((x, i) => (
            <div
              key={x.name}
              id={`${menuId}-${i}`}
              role="option"
              aria-selected={i === picker.i}
              onMouseDown={(e) => {
                e.preventDefault();
                choose(x.name);
              }}
              className={cn('grid cursor-pointer gap-px rounded-lg px-2.5 py-1.5 text-[13px] leading-snug text-muted', i === picker.i ? 'bg-accent-soft' : 'hover:bg-surface-2')}
            >
              <b className="font-mono text-[13px] font-medium text-ink">{x.snippet ?? `@${x.name}`}</b>
              <span className="truncate">{x.about}</span>
            </div>
          ))}
        </div>
      </div>
      {hint && !note && (
        <p id={hintId} className="text-xs text-muted">
          {hint}
        </p>
      )}
      {note && (
        <p id={noteId} className={cn('text-xs', error ? 'text-error' : 'text-warn')} role={error ? 'alert' : undefined}>
          {note}
        </p>
      )}
      {footer}
    </div>
  );
}
