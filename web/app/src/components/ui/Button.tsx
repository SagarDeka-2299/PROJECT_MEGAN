import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from 'react';
import { cn } from './cn';
import { Spinner } from './Spinner';

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'ink';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: 'sm' | 'md' | 'lg';
  icon?: ReactNode;
  loading?: boolean;
}

const variants: Record<ButtonVariant, string> = {
  primary: 'bg-accent text-accent-ink hover:brightness-110 active:brightness-95',
  ink: 'bg-ink-2 text-canvas hover:bg-ink',
  secondary: 'bg-surface-2 text-ink-2 hover:bg-surface-3',
  ghost: 'bg-transparent text-ink-2 hover:bg-surface-2',
  danger: 'bg-error text-white hover:brightness-110',
};

const sizes = { sm: 'h-8 px-3 text-[13px] gap-1.5', md: 'h-9 px-4 text-sm gap-2', lg: 'h-11 px-5 text-[15px] gap-2' };

/** A button. Pill-shaped, flat, with an optional leading icon and a busy state. */
export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button({ variant = 'secondary', size = 'md', icon, loading, className, children, disabled, ...rest }, ref) {
  return (
    <button
      ref={ref}
      className={cn('inline-flex select-none items-center justify-center whitespace-nowrap rounded-full font-medium transition-[background,filter,color] duration-150 disabled:opacity-50', variants[variant], sizes[size], className)}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      {...rest}
    >
      {loading ? <Spinner size={14} /> : icon}
      {children}
    </button>
  );
});
