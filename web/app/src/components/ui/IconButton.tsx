import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from 'react';
import { cn } from './cn';

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** Required: what the button does, for screen readers and the tooltip. */
  label: string;
  icon: ReactNode;
  size?: 'sm' | 'md';
  active?: boolean;
}

/** A round icon-only button with an accessible name. */
export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton({ label, icon, size = 'md', active, className, ...rest }, ref) {
  return (
    <button
      ref={ref}
      aria-label={label}
      title={label}
      aria-pressed={active ?? undefined}
      className={cn(
        'inline-grid shrink-0 place-items-center rounded-full text-muted transition-colors duration-150 hover:bg-surface-2 hover:text-ink disabled:opacity-40',
        size === 'sm' ? 'size-8' : 'size-9',
        active && 'bg-surface-2 text-ink',
        className,
      )}
      {...rest}
    >
      {icon}
    </button>
  );
});
