// One value of a few, as a capsule: clicked, a small menu opens under it
// (classic FlowPick). Each option may say what it does, and the menu may end
// with an action ("New variable").

import { CaretDown, Check, Plus } from '@phosphor-icons/react';
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { cn } from '../../components/ui';

export interface PickOption {
  value: string;
  label?: string;
  /** A line under the label. */
  about?: string;
  /** A word on the right (a type, "default"). */
  note?: string;
  color?: string;
  icon?: ReactNode;
  title?: string;
  disabled?: boolean;
}

/** A capsule that opens a menu of options; `action` adds one more line at the end. */
export function Pick({ label, value, options, placeholder = 'Choose', onChange, action, className }: { label: string; value: string; options: PickOption[]; placeholder?: string; onChange: (v: string) => void; action?: { label: string; run: () => void }; className?: string }) {
  const [open, setOpen] = useState(false);
  const btn = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const cur = options.find((o) => o.value === value);

  // It stays under its button as the panel scrolls, and above it near the bottom.
  useLayoutEffect(() => {
    if (!open) return;
    const m = menu.current;
    const b = btn.current;
    if (!m || !b) return;
    const place = () => {
      const r = b.getBoundingClientRect();
      const up = r.bottom + m.offsetHeight + 8 > innerHeight;
      m.style.left = `${Math.max(8, Math.min(r.left, innerWidth - m.offsetWidth - 8))}px`;
      m.style.top = `${up ? Math.max(8, r.top - m.offsetHeight - 4) : r.bottom + 4}px`;
      m.style.visibility = 'visible';
    };
    place();
    (m.querySelector<HTMLElement>('[aria-selected="true"]') || m.querySelector<HTMLElement>('button'))?.focus({ preventScroll: true });
    const shut = (e: PointerEvent) => {
      if (!m.contains(e.target as Node) && !b.contains(e.target as Node)) setOpen(false);
    };
    const moved = (e: Event) => {
      if (!m.contains(e.target as Node)) place();
    };
    document.addEventListener('pointerdown', shut);
    window.addEventListener('scroll', moved, true);
    return () => {
      document.removeEventListener('pointerdown', shut);
      window.removeEventListener('scroll', moved, true);
    };
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const esc = (e: globalThis.KeyboardEvent) => e.key === 'Escape' && setOpen(false);
    addEventListener('keydown', esc);
    return () => removeEventListener('keydown', esc);
  }, [open]);

  const keys = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      btn.current?.focus();
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const all = [...(menu.current?.querySelectorAll<HTMLElement>('button:not(:disabled)') || [])];
      const i = all.indexOf(document.activeElement as HTMLElement);
      all[(i + (e.key === 'ArrowDown' ? 1 : all.length - 1)) % all.length]?.focus();
    }
  };
  const done = (fn: () => void) => {
    setOpen(false);
    btn.current?.focus();
    fn();
  };
  const tint = cur?.color || 'var(--accent)';

  return (
    <>
      <button
        ref={btn}
        type="button"
        aria-label={`${label}: ${cur?.label ?? cur?.value ?? 'not chosen'}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((x) => !x)}
        className={cn('inline-flex h-[30px] max-w-full items-center gap-1.5 justify-self-start rounded-full border px-3 text-[13px] font-medium transition-colors', cur ? 'text-ink' : 'border-dashed border-hairline-strong text-muted hover:text-ink', className)}
        style={cur ? { borderColor: tint, background: `color-mix(in srgb, ${tint} 14%, var(--surface))` } : undefined}
      >
        {cur?.icon ?? (cur?.color && <span className="size-2 shrink-0 rounded-full" style={{ background: cur.color }} aria-hidden />)}
        <span className="truncate">{cur ? (cur.label ?? cur.value) : placeholder}</span>
        {cur?.note && <small className="text-[11px] font-normal text-muted">{cur.note}</small>}
        <CaretDown size={12} className="shrink-0 text-muted" aria-hidden />
      </button>
      {open &&
        createPortal(
          <div
            ref={menu}
            role="listbox"
            aria-label={label}
            onKeyDown={keys}
            style={{ visibility: 'hidden' }}
            className="fixed z-50 grid max-h-[min(360px,60vh)] w-max min-w-[200px] max-w-[min(320px,calc(100vw-16px))] gap-0.5 overflow-y-auto rounded-xl border border-hairline bg-surface p-1 shadow-[0_2px_6px_rgba(12,10,9,0.08),0_16px_44px_rgba(12,10,9,0.16)]"
          >
            {options.map((o) => (
              <button
                key={o.value}
                type="button"
                role="option"
                aria-selected={o.value === value}
                disabled={o.disabled}
                title={o.title}
                onClick={() =>
                  done(() => {
                    if (o.value !== value) onChange(o.value);
                  })
                }
                className="flex items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] text-ink-2 hover:bg-surface-2 focus-visible:bg-surface-2 focus-visible:outline-none disabled:opacity-50"
              >
                <span className="grid w-4 shrink-0 place-items-center text-muted">{o.icon ?? (o.color && <span className="size-2 rounded-full" style={{ background: o.color }} aria-hidden />)}</span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-medium text-ink">{o.label ?? o.value}</span>
                  {o.about && <small className="block text-xs text-muted">{o.about}</small>}
                </span>
                {o.note && <em className="text-[11px] not-italic text-muted">{o.note}</em>}
                {o.value === value && <Check size={14} className="shrink-0 text-accent" aria-hidden />}
              </button>
            ))}
            {action && (
              <button type="button" onClick={() => done(action.run)} className="mt-0.5 flex items-center gap-2 rounded-lg border-t border-hairline px-2 py-1.5 text-left text-[13px] font-medium text-accent hover:bg-surface-2 focus-visible:bg-surface-2 focus-visible:outline-none">
                <Plus size={14} aria-hidden />
                {action.label}
              </button>
            )}
          </div>,
          document.body,
        )}
    </>
  );
}
