import { BracketsCurly, HardDrives, Plug, Robot } from '@phosphor-icons/react';
import { cn } from '../../../../components/ui';

const LOOK = {
  http: { icon: Plug, tone: 'bg-[color-mix(in_srgb,var(--info)_14%,var(--surface))] text-info' },
  code: { icon: BracketsCurly, tone: 'bg-accent-soft text-accent' },
  mcp: { icon: HardDrives, tone: 'bg-[color-mix(in_srgb,var(--success)_14%,var(--surface))] text-success' },
  agent: { icon: Robot, tone: 'bg-surface-2 text-ink-2' },
};

/** A tool kind's round icon (`agent`: an A2A agent). */
export function KindIcon({ kind, big }: { kind: keyof typeof LOOK; big?: boolean }) {
  const { icon: Icon, tone } = LOOK[kind];
  return (
    <span className={cn('grid shrink-0 place-items-center rounded-lg', big ? 'size-10' : 'size-8', tone)} aria-hidden>
      <Icon size={big ? 20 : 16} />
    </span>
  );
}
