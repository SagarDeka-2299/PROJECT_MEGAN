import type { HTMLAttributes, ReactNode } from 'react';
import { cn } from './cn';

/** A flat surface with a hairline. */
export function Card({ className, children, ...rest }: HTMLAttributes<HTMLElement>) {
  return (
    <section className={cn('rounded-[var(--radius)] border border-hairline bg-surface', className)} {...rest}>
      {children}
    </section>
  );
}

/** A card's header: an icon + eyebrow title, an optional subtitle, and actions on the right. */
export function CardHeader({ icon, title, subtitle, actions, className }: { icon?: ReactNode; title: ReactNode; subtitle?: ReactNode; actions?: ReactNode; className?: string }) {
  return (
    <header className={cn('flex min-h-12 items-center gap-3 px-4 pt-3', className)}>
      <div className="min-w-0 flex-1">
        <h2 className="flex items-center gap-2 text-[13px] font-medium text-ink-2">
          {icon && <span className="text-muted" aria-hidden>{icon}</span>}
          <span className="truncate">{title}</span>
        </h2>
        {subtitle && <p className="mt-0.5 truncate text-xs text-muted">{subtitle}</p>}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-1">{actions}</div>}
    </header>
  );
}

export function CardBody({ className, children, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={cn('px-4 pb-4 pt-2', className)} {...rest}>
      {children}
    </div>
  );
}
