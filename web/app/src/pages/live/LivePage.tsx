import { ChatCircleDots, ClockCounterClockwise, Coins, FlowArrow, ListBullets, Timer, TreeStructure } from '@phosphor-icons/react';
import { useEffect, useState } from 'react';
import { Button, Card, CardHeader, Tabs, type TabItem } from '../../components/ui';
import { api } from '../../lib/api';
import { useConnection } from '../../lib/connection';
import { navigate, useRoute } from '../../lib/router';
import { useBrowserCall } from '../../features/audio/browserCall';
import { countLine } from '../../features/conversation/fold';
import { Transcript } from '../../features/conversation/Transcript';
import { EventLog, useLiveEventRows } from '../../features/events/EventLog';
import { LatencyPanel } from '../../features/events/LatencyPanel';
import { UsagePanel } from '../../features/events/UsagePanel';
import StateView from '../../features/flows/StateView';
import { PipelineTimeline } from '../../features/timeline/PipelineTimeline';
import { AgentTools } from './AgentTools';
import { CallBar, LiveCalls } from './CallBar';
import { flowChoices } from './flows';
import { liveStore, useLiveStore } from './liveStore';
import { VoicesCard } from './VoicesCard';

type Pane = 'latency' | 'usage' | 'events' | 'state';
const PANES: Pane[] = ['latency', 'usage', 'events', 'state'];

/**
 * The call in progress: the call bar, the conversation as it streams (both
 * voices and their fillers in one timeline), the voices, latency, usage,
 * events and state, the pipeline profile, and the agent's tools.
 */
export default function LivePage() {
  useLiveStore();
  const route = useRoute();
  const active = useConnection((s) => s.call.active);
  const status = useConnection((s) => s.status);
  const voice = useConnection((s) => s.voice);
  const usage = useConnection((s) => s.usage);
  const settings = useConnection((s) => s.settings);
  const phase = useConnection((s) => s.snapshot?.phase);
  const call = useBrowserCall();
  const [all, setAll] = useState(false);
  const [modules, setModules] = useState<Record<string, any> | null>(null);

  const fold = liveStore.fold;
  const lines = liveStore.lines(voice?.fillers);
  const hadCall = fold.lines.length > 0 || liveStore.callNow() > 0;
  // The flow this call follows: the one this browser started it with.
  const flowDef = call.flow ? (flowChoices(settings).find((c) => c.name === call.flow)?.def ?? null) : null;
  const hasState = !!flowDef || liveStore.stateEvents.length > 0;
  const asked = route.parts[0] as Pane;
  const pane: Pane = PANES.includes(asked) && (asked !== 'state' || hasState) ? asked : 'latency';
  const setPane = (p: Pane) => navigate('live', p === 'latency' ? [] : [p], true);
  const events = useLiveEventRows(pane === 'events' && active && status === 'connected', all);

  // The providers' speed in this call, every few seconds while it runs.
  useEffect(() => {
    if (!active) return;
    let alive = true;
    const poll = () =>
      api
        .live()
        .then((d) => alive && setModules(d?.latency ?? null))
        .catch(() => {});
    poll();
    const id = setInterval(poll, 5000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [active]);

  const tabs: TabItem<Pane>[] = [
    { id: 'latency', label: 'Latency', icon: <Timer size={14} /> },
    { id: 'usage', label: 'Usage', icon: <Coins size={14} /> },
    { id: 'events', label: 'Events', icon: <ListBullets size={14} /> },
    ...(hasState ? [{ id: 'state' as Pane, label: 'State', icon: <FlowArrow size={14} /> }] : []),
  ];

  return (
    <div className="grid grid-cols-[minmax(0,1fr)] gap-4">
      <CallBar hadCall={hadCall} />
      <LiveCalls />
      <div className="grid grid-cols-[minmax(0,1fr)] gap-4 lg:grid-cols-2 xl:grid-cols-[minmax(0,0.9fr)_minmax(0,1.3fr)_minmax(0,1fr)]">
        <Card className="order-1 flex h-[520px] flex-col xl:order-2 xl:h-[600px]">
          <CardHeader
            icon={<ChatCircleDots size={16} />}
            title="Conversation"
            subtitle={lines.length ? countLine(lines) : 'Both voices, their fillers and asides, in order'}
            actions={
              !active && hadCall ? (
                <Button size="sm" variant="ghost" icon={<ClockCounterClockwise size={14} />} onClick={() => navigate('history')}>
                  In History
                </Button>
              ) : undefined
            }
          />
          <Transcript
            className="min-h-0 flex-1"
            lines={lines}
            live={{ hearing: fold.hearing, tokens: fold.tokens, speaking: active && phase === 'speaking', upcomingId: fold.upcomingId }}
            follow
            announce
            empty={active ? { title: 'Nothing said yet', text: 'The transcript streams here as the call goes: the caller, VESPER, and every filler in between.' } : { title: 'No call yet', text: 'Start a call, or watch one started elsewhere: the conversation streams here.' }}
          />
        </Card>

        <Card className="order-2 flex h-[520px] flex-col xl:order-3 xl:h-[600px]">
          <div className="flex items-center gap-2 px-2 pt-1">
            <Tabs items={tabs} value={pane} onChange={setPane} label="Call details" className="min-w-0 flex-1 border-b-0" />
            {pane === 'events' && (
              <Button size="sm" variant={all ? 'secondary' : 'ghost'} aria-pressed={all} onClick={() => setAll(!all)} title="Also show mic levels, tokens and other per-frame changes">
                Every frame
              </Button>
            )}
          </div>
          <div className="min-h-0 flex-1 border-t border-hairline" role="tabpanel" aria-label={tabs.find((t) => t.id === pane)?.label}>
            {pane === 'latency' && <LatencyPanel className="h-full" turns={liveStore.turns} modules={active ? modules : null} />}
            {pane === 'usage' && <UsagePanel className="h-full" usage={usage?.call} />}
            {pane === 'events' && <EventLog className="h-full" rows={events.rows} callId={events.callId} all={all} follow />}
            {pane === 'state' && (
              <div className="h-full overflow-auto">
                <StateView events={liveStore.stateEvents} flow={flowDef} />
              </div>
            )}
          </div>
        </Card>

        <div className="order-3 grid min-w-0 grid-cols-[minmax(0,1fr)] content-start items-start gap-4 lg:col-span-2 lg:grid-cols-2 xl:order-1 xl:col-span-1 xl:grid-cols-1">
          <VoicesCard />
          <AgentTools />
        </div>

        <Card className="order-4 lg:col-span-2 xl:col-span-3">
          <CardHeader icon={<TreeStructure size={16} />} title="Pipeline" subtitle="Every module, on the same time axis as the voices · hover a piece for what caused it" />
          <div className="px-3 pb-3 pt-1">
            <PipelineTimeline mode="live" model={() => liveStore.timeline} now={() => liveStore.callNow()} running={active} version={liveStore.getVersion()} />
          </div>
        </Card>
      </div>
    </div>
  );
}
