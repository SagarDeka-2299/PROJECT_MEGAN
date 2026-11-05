import type { ReactNode } from 'react';
import { cn } from './cn';

/** What a place shows before it has anything: a headline, a line of help, an action. */
export function EmptyState({ icon, title, children, action, className }: { icon?: ReactNode; title: ReactNode; children?: ReactNode; action?: ReactNode; className?: string }) {
  return (
    <div className={cn('grid place-items-center gap-2 px-6 py-10 text-center', className)}>
      {icon && <div className="mb-1 text-muted-soft" aria-hidden>{icon}</div>}
      <p className="font-display text-2xl font-light text-ink-2">{title}</p>
      {children && <p className="max-w-md text-sm text-muted">{children}</p>}
      {action && <div className="mt-2">{action}</div>}
    </div>
  );
}
