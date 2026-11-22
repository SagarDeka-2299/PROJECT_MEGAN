import { ListBullets } from '@phosphor-icons/react';
import { Fragment, memo, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { cn, EmptyState, Spinner } from '../../components/ui';
import { api, url } from '../../lib/api';
import { connection } from '../../lib/connection';
import { reducedMotion } from '../timeline/theme';
import { ROWS } from '../timeline/model';

/** One event in plain words (vesperd renders them from its templates). */
export interface EventRow {
  seq: number;
  t_ms: number;
  turn?: number | null;
  stage?: string | null;
  type: string;
  keyframe?: boolean;
  quiet?: boolean;
  headline?: string | null;
  module?: string | null;
  role?: string | null;
  lines: { text: string; quiet?: boolean }[];
}

const ROLE: Record<string, string> = { starts: '▸ starts', ends: '■ ends', output: '● output', decision: '◆ decision', flush: '│ flush', progress: '· update', interrupt: '✕ interrupt', fault: '! fault', state: '↻ phase' };
const MOD_HUE: Record<string, string> = Object.fromEntries(ROWS.map((r) => [r.name, r.hue]));

export interface EventLogProps {
  rows: EventRow[];
  /** The call the rows are of (for the state each event left). */
  callId: string | null;
  /** Also the quiet lines (per-frame changes). */
  all: boolean;
  /** The event at the playhead (saved calls). */
  activeSeq?: number | null;
  /** Scroll the active row into view (while playing). */
  trackActive?: boolean;
  /** Keep the newest in view while the reader is at the bottom (live). */
  follow?: boolean;
  loading?: boolean;
  className?: string;
}

/** The call's events in plain words, grouped by turn; click one for what it changed in the state. */
export function EventLog({ rows, callId, all, activeSeq, trackActive, follow, loading, className }: EventLogProps) {
  const box = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const [open, setOpen] = useState<number | null>(null);
  useLayoutEffect(() => {
    const el = box.current;
    if (el && follow && atBottom.current) el.scrollTop = el.scrollHeight;
  }, [rows, follow]);
  useEffect(() => {
    if (!trackActive || activeSeq === null || activeSeq === undefined) return;
    box.current?.querySelector<HTMLElement>(`[data-seq="${activeSeq}"]`)?.scrollIntoView?.({ block: 'center', behavior: reducedMotion() ? 'auto' : 'smooth' });
  }, [activeSeq, trackActive]);
  if (loading && !rows.length)
    return (
      <div className={cn('grid place-items-center', className)}>
        <Spinner />
      </div>
    );
  if (!rows.length)
    return (
      <div className={cn('grid place-items-center', className)}>
        <EmptyState icon={<ListBullets size={30} />} title="No events yet">
          What each module does shows here in plain words.
        </EmptyState>
      </div>
    );
  // The newest 3,000 (a long call has many more).
  const shown = rows.length > 3000 ? rows.slice(-3000) : rows;
  return (
    <div
      ref={box}
      onScroll={() => {
        const el = box.current;
        if (el) atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
      }}
      className={cn('overflow-y-auto overscroll-contain', className)}
      role="list"
      aria-label="Events of the call"
    >
      {shown.map((r, i) => {
        const prev = shown[i - 1];
        const head = !prev || prev.turn !== r.turn;
        return (
          <Fragment key={r.seq}>
            {head && <div className="sticky top-0 z-[1] border-b border-hairline bg-surface/95 px-4 py-1 text-[11px] font-semibold uppercase tracking-wider text-muted backdrop-blur">{r.turn ? `Turn ${r.turn}` : 'Before the first turn'}</div>}
            <EventLine row={r} all={all} active={r.seq === activeSeq} open={open === r.seq} onToggle={() => setOpen(open === r.seq ? null : r.seq)} />
            {open === r.seq && callId && <StateDiff callId={callId} seq={r.seq} />}
          </Fragment>
        );
      })}
    </div>
  );
}

const EventLine = memo(function EventLine({ row: r, all, active, open, onToggle }: { row: EventRow; all: boolean; active: boolean; open: boolean; onToggle: () => void }) {
  const hue = r.module ? MOD_HUE[r.module] ?? '--muted' : null;
  const lines = r.lines.filter((l) => all || !l.quiet || r.quiet);
  return (
    <div role="listitem" data-seq={r.seq}>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        className={cn('grid w-full grid-cols-[52px_minmax(0,1fr)] gap-2 border-l-2 px-4 py-1.5 text-left transition-colors duration-150 hover:bg-surface-2 sm:grid-cols-[56px_112px_minmax(0,1fr)]', active ? 'border-accent bg-accent-soft' : 'border-transparent', r.quiet && 'opacity-70')}
      >
        <span className="pt-px font-mono text-[11px] text-muted tabular">{(r.t_ms / 1000).toFixed(2)}s</span>
        <span className="hidden min-w-0 sm:block">
          {r.module && (
            <span className="inline-flex max-w-full items-center gap-1 truncate rounded-full bg-surface-2 px-1.5 py-px text-[11px] text-ink-2">
              <span className="size-1.5 shrink-0 rounded-full" style={{ background: `var(${hue})` }} aria-hidden />
              <span className="truncate">{r.module}</span>
            </span>
          )}
        </span>
        <span className="min-w-0">
          <span className="block text-[13px] leading-snug text-ink">
            {r.role && <span className="mr-1.5 font-mono text-[11px] text-muted">{ROLE[r.role] ?? r.role}</span>}
            {r.headline || r.type}
            {r.keyframe && (
              <span className="ml-1.5 text-[10px] text-muted" title="The whole state is saved here">
                ◆
              </span>
            )}
          </span>
          {lines.map((l, i) => (
            <span key={i} className={cn('block text-xs leading-snug', l.quiet ? 'text-muted-soft' : 'text-muted')}>
              {l.text}
            </span>
          ))}
        </span>
      </button>
    </div>
  );
});

/** A state as readable lines: "user › said: “…”" (nested fields joined by ›). */
export function stateLines(o: any, prefix = '', out: [string, string][] = []): [string, string][] {
  for (const [k, v] of Object.entries(o || {})) {
    const key = (prefix ? prefix + ' › ' : '') + k.replace(/_/g, ' ');
    if (v && typeof v === 'object' && !Array.isArray(v)) stateLines(v, key, out);
    else
      out.push([
        key,
        v === null || v === undefined ? '–' : typeof v === 'boolean' ? (v ? 'yes' : 'no') : typeof v === 'string' ? `“${v}”` : Array.isArray(v) ? (v.every((x) => typeof x !== 'object') ? v.join(', ') || '–' : JSON.stringify(v)) : String(v),
      ]);
  }
  return out;
}

/** What event `seq` changed in the call's state, and the whole state after it. */
function StateDiff({ callId, seq }: { callId: string; seq: number }) {
  const [d, setD] = useState<{ now: [string, string][]; before: Map<string, string> | null } | null | 'none'>(null);
  useEffect(() => {
    let live = true;
    Promise.all([api.stateAt(callId, seq).catch(() => null), seq > 1 ? api.stateAt(callId, seq - 1).catch(() => null) : Promise.resolve(null)]).then(([s, prev]) => {
      if (!live) return;
      setD(s ? { now: stateLines(s), before: prev ? new Map(stateLines(prev)) : null } : 'none');
    });
    return () => {
      live = false;
    };
  }, [callId, seq]);
  if (d === null)
    return (
      <div className="px-4 py-2">
        <Spinner size={14} />
      </div>
    );
  if (d === 'none') return <p className="mx-4 mb-2 rounded-lg bg-surface-2 px-3 py-2 text-xs text-muted">State not saved for this event.</p>;
  const changed = d.now.filter(([k, v]) => d.before?.get(k) !== v && k !== 't ms');
  return (
    <div className="mx-4 mb-2 rounded-lg bg-surface-2 px-3 py-2 text-xs">
      <p className="mb-1 font-medium text-ink-2">{d.before ? 'What this event changed' : 'The state as the call began'}</p>
      {changed.length ? (
        changed.map(([k, v]) => (
          <div key={k} className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-2">
            <span className="truncate text-muted">{k}</span>
            <span className="break-words font-mono text-ink-2">
              {d.before?.has(k) && <s className="text-muted-soft">{d.before.get(k)}</s>}
              {d.before?.has(k) && ' → '}
              {v}
            </span>
          </div>
        ))
      ) : (
        <p className="text-muted">Nothing in the state.</p>
      )}
      <details className="mt-1.5">
        <summary className="text-muted">The whole state after it ({d.now.length} fields)</summary>
        {d.now.map(([k, v]) => (
          <div key={k} className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-2">
            <span className="truncate text-muted">{k}</span>
            <span className="break-words font-mono text-ink-2">{v}</span>
          </div>
        ))}
      </details>
    </div>
  );
}

/** The live call's events, polled once a second while it runs (and the pane shows). */
export function useLiveEventRows(active: boolean, all: boolean): { rows: EventRow[]; callId: string | null } {
  const [state, setState] = useState<{ rows: EventRow[]; callId: string | null }>({ rows: [], callId: null });
  const last = useRef(0);
  const call = useRef<string | null>(null);
  useEffect(() => {
    // "Every frame" switched: start over.
    last.current = 0;
    call.current = null;
    setState({ rows: [], callId: null });
  }, [all]);
  useEffect(() => {
    if (!active) return;
    let busy = false;
    let alive = true;
    const poll = async () => {
      if (busy || (typeof document !== 'undefined' && document.hidden)) return;
      busy = true;
      try {
        const after = last.current;
        const d = await liveEvents(after, all);
        if (!alive) return;
        if (d.id !== call.current) {
          call.current = d.id;
          last.current = 0;
          // A new call: what came was after the old one's last event; fetch it from the start.
          if (after !== 0) {
            setState({ rows: [], callId: d.id });
            return;
          }
          setState({ rows: d.events as EventRow[], callId: d.id });
        } else if (d.events.length) setState((s) => ({ rows: [...s.rows, ...(d.events as EventRow[])].slice(-6000), callId: d.id }));
        last.current = d.last;
      } catch {
        /* no live call yet */
      } finally {
        busy = false;
      }
    };
    void poll();
    const id = setInterval(poll, 1000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [active, all]);
  return state;
}

/** `/api/calls/live/events` (with the quiet ones when `all`). */
async function liveEvents(after: number, all: boolean): Promise<{ id: string; events: any[]; last: number }> {
  if (!all) return api.liveEvents(after);
  const r = await fetch(url(`/api/calls/live/events?after=${after}&all=1`), { cache: 'no-store' });
  if (!r.ok) throw new Error(`HTTP ${r.status}`);
  return r.json();
}

/** A saved call's events in plain words (with the quiet ones when `all`). */
export async function pastEvents(id: string, all: boolean): Promise<EventRow[]> {
  const d = await api.call(id, all);
  return (d?.events ?? []) as EventRow[];
}

/** Whether polling is worth it: connected, with a call. */
export const canPoll = () => connection.state.status === 'connected' && connection.state.call.active;
