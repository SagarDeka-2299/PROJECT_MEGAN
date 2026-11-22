import { ArrowDownLeft, ArrowUpRight, MagnifyingGlass } from '@phosphor-icons/react';
import { useEffect, useRef, type KeyboardEvent } from 'react';
import { Badge, cn, Skeleton } from '../../components/ui';
import type { CallListItem } from '../../lib/api';
import { clock } from '../../lib/format';
import { callTitle, CHANNEL_WORD, moodLabel, moodTone, qualityTone, when } from './callMeta';

/**
 * The saved calls, newest first: a search box over a listbox (arrow keys,
 * Home / End move the selection; it follows the address).
 */
export function CallList({ calls, selected, onSelect, query, onQuery, loading }: { calls: CallListItem[] | null; selected: string | null; onSelect: (id: string) => void; query: string; onQuery: (q: string) => void; loading: boolean }) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [selected]);
  const onKey = (e: KeyboardEvent) => {
    if (!calls?.length) return;
    const i = calls.findIndex((c) => c.id === selected);
    let j = i;
    if (e.key === 'ArrowDown') j = Math.min(calls.length - 1, i + 1);
    else if (e.key === 'ArrowUp') j = Math.max(0, i - 1);
    else if (e.key === 'Home') j = 0;
    else if (e.key === 'End') j = calls.length - 1;
    else return;
    e.preventDefault();
    if (j !== i && j >= 0) {
      onSelect(calls[j].id);
      requestAnimationFrame(() => list.current?.querySelector<HTMLElement>(`[data-call="${calls[j].id}"]`)?.focus());
    }
  };
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="px-3 pb-2">
        <label className="relative block">
          <span className="sr-only">Search calls</span>
          <MagnifyingGlass size={14} className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted" aria-hidden />
          <input
            type="search"
            value={query}
            onChange={(e) => onQuery(e.target.value)}
            placeholder="Search words, numbers, moods…"
            className="h-9 w-full rounded-full border border-hairline bg-surface pl-8 pr-3 text-[13px] text-ink placeholder:text-muted-soft hover:border-hairline-strong focus:border-accent focus:outline-none"
          />
        </label>
      </div>
      <div ref={list} role="listbox" aria-label="Saved calls" className="min-h-0 flex-1 overflow-y-auto px-2 pb-2" onKeyDown={onKey}>
        {loading && !calls
          ? Array.from({ length: 6 }, (_, i) => <Skeleton key={i} className="mx-1 mb-2 h-16" />)
          : calls && !calls.length
            ? <p className="px-2 py-6 text-center text-sm text-muted">{query ? 'No call matches.' : 'No saved calls yet. A call is kept here once it ends.'}</p>
            : calls?.map((c) => {
                const sel = c.id === selected;
                const mood = moodLabel(c);
                return (
                  <button
                    key={c.id}
                    type="button"
                    role="option"
                    aria-selected={sel}
                    data-call={c.id}
                    tabIndex={sel || (!selected && c === calls[0]) ? 0 : -1}
                    onClick={() => onSelect(c.id)}
                    className={cn('mb-1 grid w-full gap-1 rounded-xl border px-3 py-2 text-left transition-colors duration-150', sel ? 'border-hairline-strong bg-surface-2' : 'border-transparent hover:bg-surface-2')}
                  >
                    <span className="flex items-center gap-2 text-[11px] text-muted">
                      <span className="tabular">{when(c.started_at)}</span>
                      <span aria-hidden>·</span>
                      <span className="font-mono tabular">{clock(c.secs)}</span>
                      {c.direction === 'inbound' && <ArrowDownLeft size={12} aria-label="inbound" />}
                      {c.direction === 'outbound' && <ArrowUpRight size={12} aria-label="outbound" />}
                    </span>
                    <span className="line-clamp-2 text-[13px] leading-snug text-ink">{callTitle(c)}</span>
                    <span className="flex flex-wrap gap-1">
                      {c.channel && <Badge className="h-5 px-2 text-[11px]">{CHANNEL_WORD[c.channel] ?? c.channel}</Badge>}
                      {c.peer && <Badge className="h-5 px-2 font-mono text-[11px]">{c.peer}</Badge>}
                      {c.quality !== null && c.quality !== undefined && (
                        <Badge tone={qualityTone(c.quality)} className="h-5 px-2 text-[11px]" title="Quality, 0–100">
                          Q {Math.round(c.quality)}
                        </Badge>
                      )}
                      {mood && (
                        <Badge tone={moodTone(c.sentiment)} className="h-5 px-2 text-[11px]" title="The caller’s mood">
                          {mood}
                        </Badge>
                      )}
                    </span>
                  </button>
                );
              })}
      </div>
    </div>
  );
}
