import { Eye, FlowArrow, HandPalm, Phone, PhoneDisconnect, Robot, WifiHigh } from '@phosphor-icons/react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Badge, Button, Card, cn, Select, Switch } from '../../components/ui';
import { connection, useConnection } from '../../lib/connection';
import { clock } from '../../lib/format';
import type { Snapshot } from '../../lib/protocol';
import { browserCall, useBrowserCall } from '../../features/audio/browserCall';
import { readWebrtcPref, writeWebrtcPref } from '../../features/audio/fallback';
import { reducedMotion } from '../../features/timeline/theme';
import { agentChoices, pickAgent, usePickedAgent } from './agents';
import { flowChoices, pickFlow, usePickedFlow } from './flows';
import { liveStore } from './liveStore';
import { camera, flowUsesCamera } from '../../features/media/camera';
import { CameraToggle } from './CameraToggle';

export const PHASES: Record<string, string> = { listening: 'Listening', hearing_user: 'Hearing the caller', thinking: 'Thinking', speaking: 'Speaking', interrupted: 'Interrupted' };

/** The line under the phase: what is going on right now, in words (from the snapshot). */
export function subline(s: Snapshot | null): ReactNode {
  if (!s) return 'Say something: VESPER is listening.';
  const t = s.t_ms ?? 0;
  const j = s.judge && t - s.judge.t_ms < 4000 ? s.judge : null;
  if (s.phase === 'hearing_user') {
    if (j?.outcome === 'not_done')
      return (
        <>
          Turn detector: <b>not done</b>
          {j.filler ? ` (said “${j.filler}”)` : ''}. Go on.
        </>
      );
    if (j?.outcome === 'garbled')
      return (
        <>
          Turn detector: <b>unclear</b>, asked the caller to repeat.
        </>
      );
    if (!s.user?.speaking && s.user?.silence_left_ms != null)
      return (
        <>
          Pause: the turn ends in <b className="tabular">{(s.user.silence_left_ms / 1000).toFixed(1)} s</b> unless the turn detector ends it first.
        </>
      );
    return s.user?.said ? `“${String(s.user.said).slice(-90)}”` : 'Listening to the caller…';
  }
  if (s.phase === 'thinking') {
    const c = s.cache?.last && t - s.cache.last.t_ms < 3000 ? s.cache.last : null;
    if (c?.route === 'as_is')
      return (
        <>
          Answering from the <b>answer cache</b> ({Number(c.score).toFixed(2)}): no LLM call.
        </>
      );
    return s.llm?.streaming ? (
      <>
        Writing the reply: <b className="tabular">{s.llm.tokens}</b> tokens so far.
      </>
    ) : (
      'Composing the reply…'
    );
  }
  if (s.phase === 'speaking')
    return s.agent?.active ? (
      <>
        Delivering an inserted <b>{s.agent.active}</b>.
      </>
    ) : (
      <>Speaking{s.tts?.sentence ? <>, sentence <b className="tabular">{s.tts.sentence}</b></> : ''}.</>
    );
  if (s.agent?.queued)
    return (
      <>
        <b>{s.agent.queued}</b> insert{s.agent.queued === 1 ? '' : 's'} waiting for their turn.
      </>
    );
  return 'Say something: VESPER is listening.';
}

/** The call's state in one word for the orb and the heading. */
export type CallView = 'offline' | 'idle' | 'mic' | 'connecting' | 'live' | 'ended';

export function callView(o: { status: string; active: boolean; stage: string; hadCall: boolean }): CallView {
  if (o.status !== 'connected') return 'offline';
  if (o.active && (o.stage === 'idle' || o.stage === 'live' || o.stage === 'ending')) return 'live';
  if (o.stage === 'mic') return 'mic';
  if (o.stage === 'starting') return 'connecting';
  if (o.active) return 'live';
  return o.hadCall ? 'ended' : 'idle';
}

const ORB: Record<string, string> = {
  listening: 'var(--voice-user)',
  hearing_user: 'var(--voice-user)',
  thinking: 'var(--chart-1)',
  speaking: 'var(--voice-agent)',
};

/** The call bar: the phase orb and what is happening, the clock, and starting, ending and interrupting calls. */
export function CallBar({ hadCall }: { hadCall: boolean }) {
  const status = useConnection((s) => s.status);
  const control = useConnection((s) => s.control);
  const offered = useConnection((s) => s.webrtc);
  const active = useConnection((s) => s.call.active);
  const own = useConnection((s) => !!s.call.own);
  const snapshot = useConnection((s) => s.snapshot);
  const settings = useConnection((s) => s.settings);
  const call = useBrowserCall();
  const choices = flowChoices(settings);
  const flow = usePickedFlow(choices);
  const agents = agentChoices(settings);
  const agent = usePickedAgent(agents);
  const followed = useConnection((s) => s.call.agent);
  const view = callView({ status, active, stage: call.stage, hadCall });
  const phase = snapshot?.phase ?? 'listening';
  const orb = useRef<HTMLDivElement>(null);
  const timer = useRef<HTMLSpanElement>(null);
  const [webrtc, setWebrtc] = useWebrtcPref();

  // The clock and the orb's breathing, every frame (no re-render).
  useEffect(() => {
    let raf = 0;
    const still = reducedMotion();
    const frame = () => {
      raf = requestAnimationFrame(frame);
      if (timer.current) {
        const txt = view === 'live' || view === 'ended' ? clock(liveStore.callNow() / 1000) : '0:00';
        if (timer.current.textContent !== txt) timer.current.textContent = txt;
      }
      if (orb.current && !still) {
        const L = liveStore.level;
        const level = view !== 'live' ? 0 : phase === 'speaking' ? L.ves : L.you;
        orb.current.style.transform = `scale(${(1 + Math.min(0.16, Math.sqrt(level / 0.2) * 0.16)).toFixed(3)})`;
      }
    };
    raf = requestAnimationFrame(frame);
    return () => cancelAnimationFrame(raf);
  }, [view, phase]);

  const heading = view === 'offline' ? (status === 'connecting' ? 'Connecting to vesperd…' : 'Reconnecting to vesperd…') : view === 'mic' ? 'Allow the microphone…' : view === 'connecting' ? (call.transport === 'webrtc' ? 'Connecting over WebRTC…' : 'Starting the call…') : view === 'live' ? PHASES[phase] ?? 'Live' : view === 'ended' ? 'Call ended' : 'Waiting for a call';
  const sub =
    view === 'live'
      ? subline(snapshot)
      : view === 'offline'
        ? 'The connection dropped. It comes back on its own; a call this browser was on ended.'
        : view === 'ended'
          ? 'It is saved in History. Start another whenever you like.'
          : !control
            ? 'Watching only: set [remote] control = true in vesperd’s config to call from here.'
            : view === 'idle'
              ? 'Press Start call and allow the microphone.'
              : '';
  const busy = call.stage !== 'idle';
  // Several calls may run at once: watching another's does not stop this browser starting its own.
  const canStart = control && status === 'connected' && !own && !busy;
  const transport = own || busy ? call.transport : null;
  const looks = flowUsesCamera(choices.find((c) => c.name === flow)?.def);
  // The camera is for this browser's own call only: it stops when that ends.
  useEffect(() => {
    if (!own && !busy) camera.close();
  }, [own, busy]);
  const counters = snapshot?.counters;
  const notice = snapshot?.notice && (snapshot.t_ms ?? 0) - snapshot.notice.t_ms < 8000 ? snapshot.notice : null;

  return (
    <Card className="flex flex-col gap-4 p-4 lg:flex-row lg:items-center">
      <div className="flex min-w-0 flex-1 items-center gap-4" aria-live="polite">
        <div className="grid size-14 shrink-0 place-items-center">
          <div
            ref={orb}
            aria-hidden
            className={cn('size-11 rounded-full transition-[background,filter,opacity] duration-200', view === 'live' ? 'opacity-100' : 'opacity-50 grayscale')}
            style={{ background: `radial-gradient(circle at 35% 30%, color-mix(in srgb, white 70%, ${ORB[phase] ?? ORB.listening}) 0%, ${ORB[phase] ?? ORB.listening} 55%, color-mix(in srgb, black 25%, ${ORB[phase] ?? ORB.listening}) 100%)`, boxShadow: view === 'live' ? `0 0 0 6px color-mix(in srgb, ${ORB[phase] ?? ORB.listening} 14%, transparent)` : undefined }}
          />
        </div>
        <div className="min-w-0 flex-1">
          <h1 className="truncate font-display text-[26px] font-light leading-tight tracking-tight text-ink">{heading}</h1>
          <p className="mt-0.5 min-h-5 truncate text-[13px] text-muted [&_b]:font-semibold [&_b]:text-ink-2">{sub}</p>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <span ref={timer} className="inline-flex h-7 items-center rounded-full bg-surface-2 px-2.5 font-mono text-[13px] text-ink-2 tabular" aria-label="Call time">
          0:00
        </span>
        {(view === 'live' || view === 'ended') && (
          <Badge>
            <span className="tabular">{counters?.turns ?? 0}</span> turn{counters?.turns === 1 ? '' : 's'}
          </Badge>
        )}
        {view === 'live' && !!counters?.barge_ins && <Badge tone="warn">{counters.barge_ins} barge-in{counters.barge_ins === 1 ? '' : 's'}</Badge>}
        {transport && (
          <Badge tone="info" icon={<WifiHigh size={12} />} title={call.fellBack ? 'WebRTC could not connect, so this call goes over the WebSocket' : 'How this call’s audio travels'}>
            {transport === 'webrtc' ? 'WebRTC' : 'WebSocket'}
            {call.fellBack && ' (fallback)'}
          </Badge>
        )}
        {active && !own && !busy && <Badge title="A call started elsewhere: this browser watches it">Watching{followed ? ` ${followed}` : ''}</Badge>}
        {notice && (
          <Badge tone={notice.error ? 'error' : 'neutral'} dot>
            <span className="max-w-60 truncate">{notice.text}</span>
          </Badge>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-2">
        {control && agents.length > 1 && (
          <label className="flex items-center gap-1.5" title="Which agent the next call is">
            <Robot size={16} className="text-muted" aria-hidden />
            <span className="sr-only">Agent</span>
            <Select value={agent} onChange={(e) => pickAgent(e.target.value)} disabled={busy || own} className="h-9 w-auto max-w-44 rounded-full text-[13px]">
              {agents.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.name}
                </option>
              ))}
            </Select>
          </label>
        )}
        {control && (
          <label className="flex items-center gap-1.5" title="What the next call follows">
            <FlowArrow size={16} className="text-muted" aria-hidden />
            <span className="sr-only">Call flow</span>
            <Select value={flow} onChange={(e) => pickFlow(e.target.value)} disabled={busy || own} className="h-9 w-auto max-w-52 rounded-full text-[13px]">
              <option value="">{agentFlowLabel(agents.find((a) => a.id === agent))}</option>
              {choices.map((c) => (
                <option key={c.name} value={c.name}>
                  {c.label}
                </option>
              ))}
            </Select>
          </label>
        )}
        {control && offered && <Switch className="items-center gap-2" checked={webrtc} onChange={setWebrtc} disabled={busy} label="Use WebRTC" />}
        {control && active && (
          <Button variant="secondary" icon={<HandPalm size={16} />} onClick={() => connection.send({ op: 'interrupt' })} title="Cut VESPER off now">
            Interrupt
          </Button>
        )}
        {control && (own || busy) && <CameraToggle wanted={looks} />}
        {control && (own || busy) ? (
          <Button variant="danger" icon={<PhoneDisconnect size={16} weight="fill" />} onClick={() => (busy ? browserCall.end() : connection.send({ op: 'end_call' }))} loading={call.stage === 'ending'}>
            End call
          </Button>
        ) : (
          <Button variant="primary" icon={<Phone size={16} weight="fill" />} disabled={!canStart} onClick={() => {
              if (looks) void camera.open();
              void browserCall.start(flow, webrtc && offered, agent);
            }}
          >
            Start call
          </Button>
        )}
      </div>
    </Card>
  );
}

/** The flow choice that leaves it to the agent, in words. */
function agentFlowLabel(a?: { flow: string }): string {
  return a?.flow ? `The agent’s flow (${a.flow})` : 'Open conversation';
}

/** Every live call (phone calls and other browsers’ too): follow one to see it. */
export function LiveCalls() {
  const calls = useConnection((s) => s.calls);
  if (calls.length < 2 && !calls.some((c) => !c.own && !c.watching)) return null;
  return (
    <nav aria-label="Live calls" className="flex flex-wrap items-center gap-2">
      <span className="text-xs font-medium uppercase tracking-wide text-muted">Live calls</span>
      {calls.map((c) => {
        const on = c.own || c.watching;
        return (
          <button
            key={c.id}
            type="button"
            aria-pressed={on}
            disabled={c.own}
            onClick={() => connection.watch(on ? null : c.id)}
            title={c.own ? 'This browser’s own call' : on ? 'Stop watching it' : 'Watch this call'}
            className={cn('inline-flex h-8 items-center gap-1.5 rounded-full border px-3 text-[13px] transition-colors', on ? 'border-accent bg-accent-soft text-ink' : 'border-hairline bg-surface text-ink-2 hover:bg-surface-2')}
          >
            {c.own ? <Phone size={14} weight="fill" aria-hidden /> : <Eye size={14} aria-hidden />}
            <span className="max-w-40 truncate">{c.agent || 'VESPER'}</span>
            <span className="font-mono text-[11px] text-muted">{c.id.slice(0, 6)}</span>
          </button>
        );
      })}
    </nav>
  );
}


function useWebrtcPref(): [boolean, (v: boolean) => void] {
  const [on, setOn] = useState(readWebrtcPref);
  return [
    on,
    (v) => {
      writeWebrtcPref(v);
      setOn(v);
    },
  ];
}
