// The live call as the Live page shows it, kept outside React so leaving the
// page and coming back loses nothing, and so per-frame events (levels, VAD)
// never re-render: the conversation (folded), the pipeline timeline, the
// voices' levels, the latency per turn and the state events. Fed by the one
// connection; a new call (or a reconnect, which replays the call's events)
// starts it over.

import { useSyncExternalStore } from 'react';
import { connection } from '../../lib/connection';
import type { Latency, Stamped } from '../../lib/protocol';
import { ConversationFold, fillerAudio, mergeHeard, type Line } from '../../features/conversation/fold';
import { SLOT_MS, TimelineModel } from '../../features/timeline/model';

export const STATE_EVENTS = new Set(['state_variable_set', 'state_changed', 'conversation_ended', 'state_work', 'state_variable_refused', 'state_variable_cleared', 'state_corrected', 'state_read_back', 'state_confirmed', 'state_inspected']);

/** Samples kept per voice (one per 40 ms). */
export const HISTORY = 240;

export class LiveStore {
  fold = new ConversationFold();
  timeline = new TimelineModel();
  turns: Latency[] = [];
  stateEvents: { t: number; type: string; data: any }[] = [];
  /** The voices' levels now, and one sample per 40 ms. */
  level = { you: 0, ves: 0, vesAt: 0, youSpeaking: false };
  hist = { you: new Float32Array(HISTORY), ves: new Float32Array(HISTORY), at: 0 };
  /** performance.now() at the call's t = 0 (best estimate: events arrive late, never early). */
  private zero = Infinity;
  private lastT = 0;
  private version = 0;
  private listeners = new Set<() => void>();
  private sampler: ReturnType<typeof setInterval> | null = null;
  private started = false;
  private scheduled = false;
  private view: { lines: Line[]; fillers: unknown } | null = null;

  /** Start following the connection (once). */
  init() {
    if (this.started) return;
    this.started = true;
    this.reset();
    for (const e of connection.events) this.onEvent(e, false);
    connection.onEvent((e) => this.onEvent(e, true));
    connection.onFrame('call_started', () => {
      this.reset();
      this.sample(true);
    });
    connection.onFrame('call_ended', () => this.sample(false));
    connection.onFrame('idle', () => this.sample(false));
    connection.onFrame('snapshot', (f) => this.onSnapshot(f.snapshot));
    if (connection.state.call.active) this.sample(true);
  }

  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };
  getVersion = () => this.version;

  /** Tell the views, at most once per frame. */
  private bump() {
    this.version++;
    if (this.scheduled) return;
    this.scheduled = true;
    const run = () => {
      this.scheduled = false;
      for (const l of this.listeners) l();
    };
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(run);
    else setTimeout(run, 16);
  }

  reset() {
    this.fold = new ConversationFold();
    this.timeline = new TimelineModel();
    this.turns = [];
    this.stateEvents = [];
    this.zero = Infinity;
    this.lastT = 0;
    this.level = { you: 0, ves: 0, vesAt: 0, youSpeaking: false };
    this.hist.you.fill(0);
    this.hist.ves.fill(0);
    this.view = null;
    this.bump();
  }

  /** The call's clock now (ms). */
  callNow(): number {
    if (!Number.isFinite(this.zero)) return this.lastT;
    return Math.max(this.lastT, performance.now() - this.zero);
  }

  private seen(t: number) {
    this.lastT = Math.max(this.lastT, t);
    this.zero = Math.min(this.zero, performance.now() - t);
  }

  private onEvent(e: Stamped, fresh: boolean) {
    const { type, data } = e.event;
    const t = e.t_ms;
    if (fresh) this.seen(t);
    else this.lastT = Math.max(this.lastT, t);
    this.timeline.apply(t, type, data);
    if (STATE_EVENTS.has(type)) {
      this.stateEvents = [...this.stateEvents, { t, type, data }];
      this.bump();
    }
    switch (type) {
      case 'vad_frame':
        this.level.you = data?.is_speech ? data.rms : (data?.rms ?? 0) * 0.3;
        this.level.youSpeaking = !!data?.is_speech;
        break;
      case 'playback_queued':
        this.level.ves = data?.level ?? 0;
        this.level.vesAt = performance.now();
        break;
    }
    if (this.fold.apply(t, type, data)) {
      this.view = null;
      this.bump();
    }
  }

  private onSnapshot(s: any) {
    if (!s) return;
    if (typeof s.t_ms === 'number' && connection.state.call.active) this.seen(s.t_ms);
    const r = s.latency?.response;
    const last = this.turns[this.turns.length - 1];
    if (r !== null && r !== undefined && (!last || last.response !== r)) {
      this.turns = [...this.turns, { ...s.latency }].slice(-200);
      this.bump();
    }
  }

  /** One level sample per 40 ms while a call runs (between calls the lanes stand still). */
  private sample(on: boolean) {
    if (this.sampler) clearInterval(this.sampler);
    this.sampler = null;
    if (!on) return;
    this.sampler = setInterval(() => {
      const L = this.level;
      if (performance.now() - L.vesAt > 120) L.ves *= 0.5; // no playback → falls to silence
      const i = this.hist.at % HISTORY;
      this.hist.you[i] = L.you;
      this.hist.ves[i] = L.ves;
      this.hist.at++;
    }, SLOT_MS);
  }

  /** The conversation as shown (lines with the caller's recognised fillers inline). */
  lines(fillers: { text?: string; audio?: string | null }[] | null | undefined): Line[] {
    if (this.view && this.view.fillers === fillers) return this.view.lines;
    // Copies: the fold mutates its lines; the view compares by value.
    const lines = mergeHeard(
      this.fold.lines.map((l) => ({ ...l })),
      this.fold.heardFillers,
      (text) => fillerAudio(fillers, text),
    );
    this.view = { lines, fillers };
    return lines;
  }
}

export const liveStore = new LiveStore();

/** Re-render when the live call's conversation, latency or state change. */
export function useLiveStore(): number {
  liveStore.init();
  return useSyncExternalStore(liveStore.subscribe, liveStore.getVersion, liveStore.getVersion);
}
