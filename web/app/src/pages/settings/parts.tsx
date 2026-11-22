// Small pieces the settings sections share: reset-to-default, editable lists,
// copyable snippets, write-only secrets, number fields and disclosures.

import { ArrowCounterClockwise, CaretRight, Check, Copy, Plus, X } from '@phosphor-icons/react';
import { useId, useState, type ReactNode } from 'react';
import { Button, Field, IconButton, Input, cn } from '../../components/ui';
import { connection } from '../../lib/connection';
import { draft, getPath, isDefault, useSettings } from './draft';

/** A section's heading. */
export function SectionHead({ title, children, actions }: { title: string; children?: ReactNode; actions?: ReactNode }) {
  return (
    <div className="mb-4 flex flex-wrap items-end justify-between gap-3">
      <div className="min-w-0">
        <h1 className="font-display text-[28px] font-light leading-tight tracking-tight text-ink">{title}</h1>
        {children && <p className="mt-1 max-w-2xl text-sm text-muted">{children}</p>}
      </div>
      {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
    </div>
  );
}

/** Back to the default at `path`: shown only when the draft differs from it. */
export function ResetButton({ path, label = 'Reset to default' }: { path: string; label?: string }) {
  const { base, cfg } = useSettings();
  if (!base || isDefault(base, cfg, path)) return null;
  return <IconButton size="sm" label={label} icon={<ArrowCounterClockwise size={14} />} onClick={() => draft.reset(path)} />;
}

/** A label with its reset button beside it. */
export function Labelled({ text, path }: { text: ReactNode; path?: string }) {
  return (
    <span className="inline-flex items-center gap-1">
      {text}
      {path && <ResetButton path={path} />}
    </span>
  );
}

/** A number setting bound to `path`, with its default as a hint and a reset. */
export function NumberSetting({ path, label, hint, unit, min = 0, max, step = 1 }: { path: string; label: string; hint?: ReactNode; unit?: string; min?: number; max?: number; step?: number }) {
  const { base, cfg } = useSettings();
  const value = getPath(cfg, path);
  const def = getPath(base?.defaults, path);
  const [text, setText] = useState<string | null>(null);
  const shown = text ?? (value == null ? '' : String(round(value)));
  const bad = text != null && (text.trim() === '' || Number.isNaN(+text) || +text < min || (max != null && +text > max));
  return (
    <Field
      label={<Labelled text={label} path={path} />}
      hint={
        <>
          {hint}
          {def != null && <span className="text-muted-soft">{`${hint ? ' · ' : ''}Default ${round(def)}${unit ? ` ${unit}` : ''}`}</span>}
        </>
      }
      error={bad ? `A number${max != null ? ` from ${min} to ${max}` : ` of at least ${min}`}` : undefined}
    >
      {(p) => (
        <div className="relative">
          <Input
            {...p}
            type="number"
            inputMode="decimal"
            min={min}
            max={max}
            step={step}
            value={shown}
            onChange={(e) => {
              const t = e.target.value;
              setText(t);
              if (t.trim() !== '' && !Number.isNaN(+t) && +t >= min && (max == null || +t <= max)) draft.setAt(path, +t);
            }}
            onBlur={() => setText(null)}
            className={unit ? 'pr-12' : undefined}
          />
          {unit && <span className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-xs text-muted">{unit}</span>}
        </div>
      )}
    </Field>
  );
}
const round = (v: number) => (typeof v === 'number' && !Number.isInteger(v) ? +v.toFixed(3) : v);

/** A text setting bound to `path`. */
export function TextSetting({ path, label, hint, placeholder, error, type = 'text', mono }: { path: string; label: string; hint?: ReactNode; placeholder?: string; error?: string | null; type?: string; mono?: boolean }) {
  const { cfg } = useSettings();
  return (
    <Field label={<Labelled text={label} path={path} />} hint={hint} error={error || undefined}>
      {(p) => <Input {...p} type={type} spellCheck={false} placeholder={placeholder} value={getPath(cfg, path) ?? ''} onChange={(e) => draft.setAt(path, e.target.value)} className={mono ? 'font-mono text-[13px]' : undefined} />}
    </Field>
  );
}

/**
 * A write-only secret: never shown, only replaced. Empty keeps the saved one.
 * `saved`: one is saved (the placeholder says so).
 */
export function SecretInput({ label, saved, value, onChange, hint, error }: { label: string; saved: boolean; value: string; onChange: (v: string) => void; hint?: ReactNode; error?: string }) {
  return (
    <Field label={label} hint={hint ?? (saved ? 'Saved. Type to replace it; leave empty to keep it.' : 'Not set.')} error={error}>
      {(p) => <Input {...p} type="password" autoComplete="new-password" spellCheck={false} placeholder={saved ? '••••••••••••••••' : 'Paste it here'} value={value} onChange={(e) => onChange(e.target.value)} />}
    </Field>
  );
}

/** A list of short texts: chips with a remove button, and a box to add one. */
export function StringList({
  label,
  hint,
  items,
  onChange,
  placeholder,
  max = 60,
  validate,
  reset,
  tone = 'neutral',
}: {
  label: string;
  hint?: ReactNode;
  items: string[];
  onChange: (items: string[]) => void;
  placeholder?: string;
  max?: number;
  validate?: (v: string) => string | null;
  reset?: string;
  tone?: 'neutral' | 'agent' | 'user';
}) {
  const id = useId();
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const add = () => {
    const t = text.trim();
    if (!t) return;
    const e = validate?.(t) ?? (items.includes(t) ? 'Already on the list' : null);
    if (e) return setError(e);
    onChange([...items, t]);
    setText('');
  };
  const chip = tone === 'agent' ? 'bg-[color-mix(in_srgb,var(--voice-agent)_12%,var(--surface))]' : tone === 'user' ? 'bg-[color-mix(in_srgb,var(--voice-user)_12%,var(--surface))]' : 'bg-surface-2';
  return (
    <div className="grid gap-1.5">
      <div className="flex items-center gap-1">
        <label htmlFor={id} className="text-[13px] font-medium text-ink-2">
          {label}
        </label>
        {reset && <ResetButton path={reset} />}
      </div>
      {hint && <p className="-mt-1 text-xs text-muted">{hint}</p>}
      <ul className="flex flex-wrap gap-1.5" aria-label={label}>
        {items.map((x, i) => (
          <li key={`${i}-${x}`} className={cn('inline-flex h-7 max-w-full items-center gap-1 rounded-full pl-3 pr-1 text-[13px] text-ink-2', chip)}>
            <span className="truncate">{x}</span>
            <button type="button" aria-label={`Remove ${x}`} onClick={() => onChange(items.filter((_, j) => j !== i))} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink">
              <X size={12} />
            </button>
          </li>
        ))}
        {!items.length && <li className="text-xs text-muted">None yet.</li>}
      </ul>
      <form
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <Input
          id={id}
          value={text}
          maxLength={max}
          placeholder={placeholder}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? `${id}-err` : undefined}
          onChange={(e) => {
            setText(e.target.value);
            setError(null);
          }}
        />
        <Button type="submit" size="md" icon={<Plus size={14} />} disabled={!text.trim()}>
          Add
        </Button>
      </form>
      {error && (
        <p id={`${id}-err`} className="text-xs text-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** Copy `text` to the clipboard, with a notice. */
export async function copy(text: string, what = 'Copied') {
  try {
    await navigator.clipboard.writeText(text);
    connection.notify(what, 'success');
    return true;
  } catch {
    connection.notify('Could not copy: select it and copy by hand', 'error');
    return false;
  }
}

/** A snippet to paste somewhere else, with a copy button. */
export function Snippet({ label, text, hint, mono = true }: { label?: ReactNode; text: string; hint?: ReactNode; mono?: boolean }) {
  const [done, setDone] = useState(false);
  return (
    <div className="grid min-w-0 gap-1.5">
      {label && <span className="text-[13px] font-medium text-ink-2">{label}</span>}
      <div className="flex min-w-0 items-start gap-1 rounded-xl border border-hairline bg-canvas-soft p-1 pl-3">
        <pre className={cn('min-w-0 flex-1 overflow-x-auto whitespace-pre-wrap break-all py-1.5 text-[12.5px] leading-relaxed text-ink-2', mono ? 'font-mono' : 'font-sans')}>{text}</pre>
        <IconButton
          size="sm"
          label={done ? 'Copied' : `Copy${typeof label === 'string' ? ` ${label}` : ''}`}
          icon={done ? <Check size={14} /> : <Copy size={14} />}
          onClick={async () => {
            if (await copy(text)) {
              setDone(true);
              setTimeout(() => setDone(false), 1500);
            }
          }}
        />
      </div>
      {hint && <p className="text-xs text-muted">{hint}</p>}
    </div>
  );
}

/** Advanced fields, tucked away until asked for. */
export function Disclosure({ title, children, defaultOpen, className }: { title: string; children: ReactNode; defaultOpen?: boolean; className?: string }) {
  return (
    <details className={cn('group rounded-xl border border-hairline', className)} open={defaultOpen}>
      <summary className="flex list-none items-center gap-2 px-3 py-2.5 text-[13px] font-medium text-ink-2 [&::-webkit-details-marker]:hidden">
        <CaretRight size={12} className="transition-transform group-open:rotate-90" aria-hidden />
        {title}
      </summary>
      <div className="grid gap-4 border-t border-hairline p-3">{children}</div>
    </details>
  );
}

/** Waiting for vesperd's settings. */
export function Waiting() {
  return <p className="py-10 text-center text-sm text-muted">Waiting for vesperd…</p>;
}

/** A card's header like the UI kit's, but its subtitle wraps instead of being cut off (settings explain themselves). */
export function CardHeader({ icon, title, subtitle, actions, className }: { icon?: ReactNode; title: ReactNode; subtitle?: ReactNode; actions?: ReactNode; className?: string }) {
  return (
    <header className={cn('flex min-h-12 items-start gap-3 px-4 pt-3', className)}>
      <div className="min-w-0 flex-1">
        <h2 className="flex items-center gap-2 text-[13px] font-medium text-ink-2">
          {icon && (
            <span className="text-muted" aria-hidden>
              {icon}
            </span>
          )}
          <span className="truncate">{title}</span>
        </h2>
        {subtitle && <p className="mt-0.5 text-xs text-muted">{subtitle}</p>}
      </div>
      {actions && <div className="flex shrink-0 flex-wrap items-center justify-end gap-1">{actions}</div>}
    </header>
  );
}
