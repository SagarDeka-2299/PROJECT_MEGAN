import { ArrowClockwise, ChatsCircle, List, SidebarSimple } from '@phosphor-icons/react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { Button, Card, cn, EmptyState, IconButton } from '../../components/ui';
import { api, type CallListItem } from '../../lib/api';
import { connection } from '../../lib/connection';
import { navigate } from '../../lib/router';
import { CallList } from './CallList';
import { matches } from './callMeta';
import { CallView, PANES, type Pane } from './CallView';

/**
 * Saved calls: a searchable list (newest first) and the picked call
 * (`#history/<call id>/<pane>`): its recording, conversation, pipeline,
 * events, latency, usage, state and insight.
 */
export default function HistoryPage({ parts }: { parts: string[] }) {
  const [calls, setCalls] = useState<CallListItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [query, setQuery] = useState('');
  const [rail, setRail] = useState(true);
  const [listOpen, setListOpen] = useState(false);
  const id = parts.find((p) => !PANES.includes(p as Pane) && p !== 'chat') ?? null;
  const pane = (parts.find((p) => PANES.includes(p as Pane)) as Pane | undefined) ?? null;

  const load = useCallback(() => {
    setLoading(true);
    api
      .calls()
      .then((d) => {
        setCalls(d.calls ?? []);
        setError(null);
      })
      .catch((e: Error) => setError(e.message))
      .finally(() => setLoading(false));
  }, []);

  useEffect(() => {
    load();
    // A call that just ended is saved a moment later.
    let t: ReturnType<typeof setTimeout> | undefined;
    const off = connection.onFrame('call_ended', () => {
      clearTimeout(t);
      t = setTimeout(load, 1500);
    });
    // Reconnected: the list may have changed.
    let was = connection.state.status;
    const offStatus = connection.subscribe(() => {
      const now = connection.state.status;
      if (now === 'connected' && was !== 'connected') load();
      was = now;
    });
    return () => {
      off();
      offStatus();
      clearTimeout(t);
    };
  }, [load]);

  // No call in the address: the newest (the address the classic app used is kept).
  useEffect(() => {
    if (!id && calls?.length) navigate('history', [calls[0].id, ...(pane ? [pane] : [])], true);
  }, [id, calls, pane]);

  const shown = useMemo(() => (calls ? calls.filter((c) => matches(c, query)) : null), [calls, query]);
  const item = calls?.find((c) => c.id === id);
  const select = (cid: string) => {
    navigate('history', [cid, ...(pane ? [pane] : [])]);
    setListOpen(false);
  };
  const setPane = (p: Pane) => id && navigate('history', p === 'pipe' ? [id] : [id, p], true);

  const list = (
    <CallList calls={shown} selected={id} onSelect={select} query={query} onQuery={setQuery} loading={loading} />
  );
  const header = (
    <div className="flex items-center gap-2 px-4 pb-2 pt-3">
      <ChatsCircle size={16} className="text-muted" aria-hidden />
      <h2 className="flex-1 text-[13px] font-medium text-ink-2">
        Calls {calls && <span className="ml-1 font-mono text-xs text-muted tabular">{calls.length}</span>}
      </h2>
      <IconButton size="sm" label="Refresh the list" icon={<ArrowClockwise size={15} />} onClick={load} />
    </div>
  );

  return (
    <div className={cn('grid grid-cols-[minmax(0,1fr)] items-start gap-4', rail ? 'lg:grid-cols-[300px_minmax(0,1fr)]' : 'lg:grid-cols-[44px_minmax(0,1fr)]')}>
      {/* Wide screens: a rail that folds away. */}
      <Card className="sticky top-[72px] hidden h-[calc(100vh-96px)] flex-col lg:flex">
        {rail ? (
          <>
            <div className="flex items-center">
              <div className="flex-1">{header}</div>
              <IconButton size="sm" className="mr-2 mt-1" label="Hide the calls" icon={<SidebarSimple size={15} />} onClick={() => setRail(false)} />
            </div>
            {list}
          </>
        ) : (
          <button type="button" onClick={() => setRail(true)} aria-label="Show the calls" className="flex h-full flex-col items-center gap-3 pt-3 text-muted hover:text-ink">
            <List size={18} />
            <span className="text-xs [writing-mode:vertical-rl]">Calls</span>
          </button>
        )}
      </Card>

      {/* Narrow screens: the list opens above the call. */}
      <div className="lg:hidden">
        <Button variant="secondary" icon={<List size={16} />} onClick={() => setListOpen(!listOpen)} aria-expanded={listOpen} className="w-full justify-start">
          {listOpen ? 'Hide the calls' : `All calls${calls ? ` (${calls.length})` : ''}`}
        </Button>
        {(listOpen || (!id && !loading)) && <Card className="mt-2 flex max-h-[60vh] flex-col">{header}{list}</Card>}
      </div>

      <div className="min-w-0">
        {error && !calls ? (
          <Card>
            <EmptyState title="Calls unavailable" action={<Button onClick={load}>Try again</Button>}>
              {error}
            </EmptyState>
          </Card>
        ) : id ? (
          <CallView key={id} id={id} pane={pane} onPane={setPane} item={item} />
        ) : calls && !calls.length ? (
          <Card>
            <EmptyState icon={<ChatsCircle size={34} />} title="No saved calls yet">
              A call is kept here once it ends: its recording, the conversation, the pipeline and what it cost.
            </EmptyState>
          </Card>
        ) : null}
      </div>
    </div>
  );
}
