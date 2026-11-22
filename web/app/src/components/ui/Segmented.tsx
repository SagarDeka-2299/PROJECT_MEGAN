import { cn } from './cn';

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  /** Shown as the tooltip. */
  hint?: string;
}

/** A row of mutually exclusive options (a radio group that looks like tabs). */
export function Segmented<T extends string>({ options, value, onChange, label, size = 'md', className }: { options: SegmentedOption<T>[]; value: T; onChange: (v: T) => void; label: string; size?: 'sm' | 'md'; className?: string }) {
  return (
    <div role="radiogroup" aria-label={label} className={cn('inline-flex rounded-full bg-surface-2 p-0.5', className)}>
      {options.map((o) => (
        <button
          key={o.value}
          role="radio"
          aria-checked={o.value === value}
          title={o.hint}
          onClick={() => onChange(o.value)}
          onKeyDown={(e) => {
            const i = options.findIndex((x) => x.value === value);
            if (e.key === 'ArrowRight' || e.key === 'ArrowDown') onChange(options[(i + 1) % options.length].value);
            if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') onChange(options[(i - 1 + options.length) % options.length].value);
          }}
          tabIndex={o.value === value ? 0 : -1}
          className={cn(
            'whitespace-nowrap rounded-full font-medium transition-colors duration-150',
            size === 'sm' ? 'h-7 px-3 text-xs' : 'h-8 px-3.5 text-[13px]',
            o.value === value ? 'bg-surface text-ink shadow-[0_0_0_1px_var(--hairline)]' : 'text-muted hover:text-ink',
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
