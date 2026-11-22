import { ArrowDownLeft, ArrowUpRight, ChatCircleDots, Coins, FlowArrow, Lightbulb, ListBullets, Timer, TreeStructure, Waveform } from '@phosphor-icons/react';
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { Badge, Button, Card, CardBody, CardHeader, EmptyState, Skeleton, Tabs, type TabItem } from '../../components/ui';
import { api, url } from '../../lib/api';
import { useConnection } from '../../lib/connection';
import { duration, words } from '../../lib/format';
import { RecordingPlayback } from '../../features/audio/recording';
import { RecordingPlayer } from '../../features/audio/RecordingPlayer';
import { lastAtOrBefore, usePlayheadValue } from '../../features/audio/usePlayhead';
import { countLine, fillerAudio, heardFromEvents, linesFromRecord, mergeHeard, type Line } from '../../features/conversation/fold';
import { Transcript } from '../../features/conversation/Transcript';
import { EventLog, pastEvents, type EventRow } from '../../features/events/EventLog';
import { LatencyPanel } from '../../features/events/LatencyPanel';
import { UsagePanel } from '../../features/events/UsagePanel';
import StateView from '../../features/flows/StateView';
import CallInsightPanel from '../../features/insight/CallInsightPanel';
import { buildPast } from '../../features/timeline/model';
import { PipelineTimeline } from '../../features/timeline/PipelineTimeline';
import { STATE_EVENTS } from '../live/liveStore';
import { CHANNEL_WORD, moodLabel, moodTone, qualityTone, whenLong } from './callMeta';
import type { CallListItem } from '../../lib/api';

export type Pane = 'pipe' | 'events' | 'lat' | 'usage' | 'state' | 'insight';
export const PANES: Pane[] = ['pipe', 'events', 'lat', 'usage', 'state', 'insight'];

type Loaded = { id: string; d: any; tl: { t: number; type: string; data: any }[] | null } | { id: string; error: true };

/** The line heard at `ms` (its from/to, or until the next line starts), or null. */
export function lineAt(lines: Line[], ms: number): number | null {
  if (ms <= 0) return null;
  const timed = lines.filter((l) => l.fromMs !== undefined && !l.heard && !l.phrase);
  for (let i = 0; i < timed.length; i++) {
    const l = timed[i];
    const next = timed[i + 1];
    const to = l.toMs ?? (next ? next.fromMs! : Infinity);
    if (ms >= l.fromMs! && ms < Math.max(to, l.fromMs! + 400)) {
      // A later line already started (overlap): the later one.
      if (next && ms >= next.fromMs!) continue;
      return l.id;
    }
  }
  return null;
}

/** One saved call: its header, the recording, the conversation (synced to playback) and its panes. */
export function CallView({ id, pane, onPane, item }: { id: string; pane: Pane | null; onPane: (p: Pane) => void; item?: CallListItem }) {
  const voice = useConnection((s) => s.voice);
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [all, setAll] = useState(false);
  const [allRows, setAllRows] = useState<EventRow[] | null>(null);
  const playerRef = useRef<RecordingPlayback | null>(null);
  if (!playerRef.current) playerRef.current = new RecordingPlayback();
  const player = playerRef.current;
  useSyncExternalStore(player.subscribe, player.getVersion, player.getVersion);
  useEffect(() => () => player.dispose(), [player]);

  useEffect(() => {
    let alive = true;
    setLoaded(null);
    setAllRows(null);
    const timeline = api.timeline(id).then((t) => t.events ?? [], () => []);
    api.call(id).then(
      async (d) => {
        if (!alive) return;
        void player.load(d?.recording ? url(d.recording) : null);
        setLoaded({ id, d, tl: null });
        const tl = await timeline;
        if (alive) setLoaded({ id, d, tl });
      },
      () => alive && setLoaded({ id, error: true }),
    );
    return () => {
      alive = false;
      player.pause();
    };
  }, [id, player]);

  useEffect(() => {
    if (!all) return;
    let alive = true;
    pastEvents(id, true).then((rows) => alive && setAllRows(rows), () => {});
    return () => {
      alive = false;
    };
  }, [all, id]);

  const ok = loaded && !('error' in loaded) && loaded.id === id ? loaded : null;
  const d = ok?.d;
  const tl = ok?.tl ?? null;
  const record = d?.record;
  const fillers = voice?.fillers;
  const lines = useMemo(() => (record ? mergeHeard(linesFromRecord(record.transcript ?? [], tl ?? []), heardFromEvents(tl ?? []), (t) => fillerAudio(fillers, t)) : []), [record, tl, fillers]);
  const endMs = record?.ended_at && record?.started_at ? new Date(record.ended_at).getTime() - new Date(record.started_at).getTime() : 0;
  const model = useMemo(() => (tl ? buildPast(tl, endMs || player.duration * 1000) : null), [tl, endMs, player.duration]);
  const stateEvents = useMemo(() => (tl ?? []).filter((e) => STATE_EVENTS.has(e.type)), [tl]);
  const rows: EventRow[] = (all ? allRows : null) ?? d?.events ?? [];
  const hasFlow = !!record?.flow?.nodes || stateEvents.length > 0;
  const current: Pane = pane && PANES.includes(pane) && (pane !== 'state' || hasFlow) ? pane : 'pipe';

  const playing = usePlayheadValue(player, (_, p) => p);
  const activeId = usePlayheadValue(player, (ms) => lineAt(lines, ms));
  const activeSeq = usePlayheadValue(player, (ms) => (ms > 0 && current === 'events' ? (rows[lastAtOrBefore(rows, ms, (r) => r.t_ms)]?.seq ?? null) : null));
  // The state view follows the recording (all of it before playback starts).
  const stateUpto = usePlayheadValue(player, (ms) => (ms > 0 && current === 'state' ? lastAtOrBefore(stateEvents, ms, (e) => e.t) + 1 : stateEvents.length));
  const shownState = useMemo(() => stateEvents.slice(0, stateUpto), [stateEvents, stateUpto]);

  if (loaded && 'error' in loaded && loaded.id === id)
    return (
      <Card>
        <EmptyState title="Not found">That call is no longer saved.</EmptyState>
      </Card>
    );

  const tabs: TabItem<Pane>[] = [
    { id: 'pipe', label: 'Pipeline', icon: <TreeStructure size={14} /> },
    { id: 'events', label: 'Events', icon: <ListBullets size={14} /> },
    { id: 'lat', label: 'Latency', icon: <Timer size={14} /> },
    { id: 'usage', label: 'Usage', icon: <Coins size={14} /> },
    ...(hasFlow ? [{ id: 'state' as Pane, label: 'State', icon: <FlowArrow size={14} /> }] : []),
    { id: 'insight', label: 'Insight', icon: <Lightbulb size={14} /> },
  ];
  const channel = record?.channel || item?.channel;
  const direction = record?.direction || item?.direction;
  const peer = record?.peer ?? item?.peer;
  const mood = item ? moodLabel(item) : null;
  const models = record ? [['STT', record.stt_backend], ['LLM', record.llm_backend], ['TTS', record.tts_backend], ['VAD', record.vad_backend]].filter(([, v]) => v) : [];
  const secs = endMs ? endMs / 1000 : item?.secs;

  return (
    <div className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4">
      <Card className="p-4">
        {record ? (
          <div className="grid gap-2">
            <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
              <h1 className="font-display text-[24px] font-light leading-tight tracking-tight text-ink">{whenLong(record.started_at)}</h1>
              <span className="text-sm text-muted">{duration(secs)}</span>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              {channel && <Badge tone="info">{CHANNEL_WORD[channel] ?? channel}</Badge>}
              {direction && (
                <Badge icon={direction === 'inbound' ? <ArrowDownLeft size={12} /> : <ArrowUpRight size={12} />}>{words(direction)}</Badge>
              )}
              {peer && <Badge className="font-mono">{peer}</Badge>}
              {record.requested_by && <Badge title="Who asked for this call">by {record.requested_by}</Badge>}
              {record.flow?.name && <Badge icon={<FlowArrow size={12} />}>{record.flow.name}</Badge>}
              {item?.quality !== null && item?.quality !== undefined && <Badge tone={qualityTone(item.quality)}>Quality {Math.round(item.quality)}</Badge>}
              {mood && <Badge tone={moodTone(item?.sentiment)}>{mood}</Badge>}
              {item?.outcome && <Badge>{words(item.outcome)}</Badge>}
            </div>
            {models.length > 0 && (
              <p className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-muted">
                {models.map(([k, v]) => (
                  <span key={k}>
                    {k} <span className="font-mono text-ink-2">{v}</span>
                  </span>
                ))}
              </p>
            )}
            {item?.summary && <p className="max-w-3xl text-[13px] leading-relaxed text-body">{item.summary}</p>}
          </div>
        ) : (
          <div className="grid gap-2">
            <Skeleton className="h-7 w-80 max-w-full" />
            <Skeleton className="h-5 w-56" />
          </div>
        )}
      </Card>

      <Card>
        <CardHeader icon={<Waveform size={16} />} title="Recording" subtitle="A lane per track · the ear hears or silences it · click to jump" />
        <CardBody>
          <RecordingPlayer player={player} />
        </CardBody>
      </Card>

      <div className="grid grid-cols-[minmax(0,1fr)] gap-4 lg:grid-cols-[minmax(0,5fr)_minmax(0,7fr)]">
        <Card className="flex h-[560px] flex-col lg:h-[640px]">
          <CardHeader icon={<ChatCircleDots size={16} />} title="Conversation" subtitle={record ? `${countLine(lines)}${player.state === 'ready' ? ' · click a line to play it' : ''}` : 'Loading…'} />
          {record ? (
            <Transcript className="min-h-0 flex-1" lines={lines} activeId={activeId} trackActive={playing} onSeek={player.state === 'ready' ? (ms) => player.seek(ms, true) : undefined} empty={{ title: 'No words', text: 'Nothing was said in this call.' }} />
          ) : (
            <div className="grid gap-3 p-4">
              {Array.from({ length: 5 }, (_, i) => (
                <Skeleton key={i} className={i % 2 ? 'ml-auto h-14 w-2/3' : 'h-12 w-3/4'} />
              ))}
            </div>
          )}
        </Card>

        <Card className="flex h-[560px] min-w-0 flex-col lg:h-[640px]">
          <div className="flex items-center gap-2 px-2 pt-1">
            <Tabs items={tabs} value={current} onChange={onPane} label="Call details" className="min-w-0 flex-1 border-b-0" />
            {current === 'events' && (
              <Button size="sm" variant={all ? 'secondary' : 'ghost'} aria-pressed={all} onClick={() => setAll(!all)} title="Also show mic levels, tokens and other per-frame changes">
                Every frame
              </Button>
            )}
          </div>
          <div className="min-h-0 flex-1 overflow-hidden border-t border-hairline" role="tabpanel" aria-label={tabs.find((t) => t.id === current)?.label}>
            {current === 'pipe' &&
              (tl === null ? (
                <div className="p-4">
                  <Skeleton className="h-[360px]" />
                </div>
              ) : tl.length ? (
                <div className="h-full overflow-y-auto p-3">
                  <PipelineTimeline
                    mode="past"
                    model={() => model}
                    end={player.duration ? player.duration * 1000 : model?.end}
                    playhead={() => (player.state === 'ready' ? player.currentMs() : null)}
                    playing={() => player.playing}
                    onSeek={(ms) => player.seek(ms)}
                    heard={player.heard}
                    version={player.version}
                  />
                </div>
              ) : (
                <EmptyState title="No pipeline">This call’s events were not kept.</EmptyState>
              ))}
            {current === 'events' && <EventLog className="h-full" rows={rows} callId={id} all={all} activeSeq={activeSeq} trackActive={playing} loading={!d || (all && !allRows)} />}
            {current === 'lat' && <LatencyPanel className="h-full" turns={record?.latencies ?? []} modules={d?.latency} />}
            {current === 'usage' && <UsagePanel className="h-full" usage={d?.usage} />}
            {current === 'state' && (
              <div className="h-full overflow-auto">
                <StateView events={shownState} flow={record?.flow?.nodes ? record.flow : null} />
              </div>
            )}
            {current === 'insight' && (
              <div className="h-full overflow-auto">
                <CallInsightPanel callId={id} />
              </div>
            )}
          </div>
        </Card>
      </div>
    </div>
  );
}
