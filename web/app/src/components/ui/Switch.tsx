import { useId, type ReactNode } from 'react';
import { cn } from './cn';

/** An on/off switch with its label (and an optional hint). */
export function Switch({ checked, onChange, label, hint, disabled, className }: { checked: boolean; onChange: (v: boolean) => void; label: ReactNode; hint?: ReactNode; disabled?: boolean; className?: string }) {
  const id = useId();
  return (
    <div className={cn('flex items-start justify-between gap-4', className)}>
      <label htmlFor={id} className="grid gap-0.5">
        <span className="text-[13px] font-medium text-ink-2">{label}</span>
        {hint && <span className="text-xs text-muted">{hint}</span>}
      </label>
      <button
        id={id}
        role="switch"
        aria-checked={checked}
        disabled={disabled}
        onClick={() => onChange(!checked)}
        className={cn('relative mt-0.5 h-6 w-10 shrink-0 rounded-full transition-colors duration-150 disabled:opacity-50', checked ? 'bg-accent' : 'bg-surface-3')}
      >
        <span className={cn('absolute left-0.5 top-0.5 size-5 rounded-full bg-white shadow-sm transition-transform duration-150', checked && 'translate-x-4')} />
      </button>
    </div>
  );
}
