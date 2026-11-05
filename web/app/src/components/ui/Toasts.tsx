import { CheckCircle, Info, WarningCircle, X } from '@phosphor-icons/react';
import { connection, useConnection } from '../../lib/connection';
import { cn } from './cn';

/** The connection's notices, bottom right; errors are announced to screen readers. */
export function Toasts() {
  const notices = useConnection((s) => s.notices);
  return (
    <div className="pointer-events-none fixed bottom-4 right-4 z-50 flex w-[min(380px,calc(100%-32px))] flex-col gap-2" aria-live="polite">
      {notices.map((n) => (
        <div key={n.id} role={n.kind === 'error' ? 'alert' : 'status'} className={cn('animate-in pointer-events-auto flex items-start gap-2 rounded-2xl border px-3.5 py-2.5 text-[13px] shadow-lg', n.kind === 'error' ? 'border-[color-mix(in_srgb,var(--error)_35%,var(--hairline))] bg-surface text-ink' : 'border-hairline bg-ink-2 text-canvas')}>
          {n.kind === 'error' ? <WarningCircle size={16} className="mt-0.5 shrink-0 text-error" /> : n.kind === 'success' ? <CheckCircle size={16} className="mt-0.5 shrink-0" /> : <Info size={16} className="mt-0.5 shrink-0" />}
          <span className="flex-1 leading-snug">{n.text}</span>
          <button onClick={() => connection.dismiss(n.id)} aria-label="Dismiss" className="opacity-60 hover:opacity-100">
            <X size={14} />
          </button>
        </div>
      ))}
    </div>
  );
}
