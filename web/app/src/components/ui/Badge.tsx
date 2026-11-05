import type { ReactNode } from 'react';
import { cn } from './cn';

export type Tone = 'neutral' | 'accent' | 'success' | 'warn' | 'error' | 'info' | 'user' | 'agent';

const tones: Record<Tone, string> = {
  neutral: 'bg-surface-2 text-ink-2',
  accent: 'bg-[color-mix(in_srgb,var(--accent)_14%,var(--surface))] text-accent',
  success: 'bg-[color-mix(in_srgb,var(--success)_14%,var(--surface))] text-success',
  warn: 'bg-[color-mix(in_srgb,var(--warn)_16%,var(--surface))] text-warn',
  error: 'bg-[color-mix(in_srgb,var(--error)_14%,var(--surface))] text-error',
  info: 'bg-[color-mix(in_srgb,var(--info)_14%,var(--surface))] text-info',
  user: 'bg-[color-mix(in_srgb,var(--voice-user)_14%,var(--surface))] text-voice-user',
  agent: 'bg-[color-mix(in_srgb,var(--voice-agent)_14%,var(--surface))] text-voice-agent',
};

/** A small pill. `dot`: a leading dot in the tone's colour (pulsing when `live`). */
export function Badge({ tone = 'neutral', dot, live, icon, className, children, title }: { tone?: Tone; dot?: boolean; live?: boolean; icon?: ReactNode; className?: string; children: ReactNode; title?: string }) {
  return (
    <span title={title} className={cn('inline-flex h-6 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 text-xs font-medium', tones[tone], className)}>
      {dot && <span className={cn('size-1.5 rounded-full bg-current', live && 'live-dot')} aria-hidden />}
      {icon}
      {children}
    </span>
  );
}
