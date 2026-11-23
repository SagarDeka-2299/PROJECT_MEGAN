// One connection to vesperd for the whole app: the WebSocket, everything it
// tells us (the call, its events and snapshot, usage, voice, settings, topics),
// and the ways to ask it things (commands, and ops answered by a reply).
//
// Components read it with `useConnection(selector)` / `useEvents()` /
// `useTopic(name)`; nothing else opens a socket.

import { useSyncExternalStore } from 'react';
import { httpBase, initialAddress, isPortal, remember, wsUrl } from './backbone';
import type { DirectorCommand, HostCommand, LiveCall, Rates, RpcOp, ServerFrame, Snapshot, Stamped } from './protocol';

export type ConnStatus = 'connecting' | 'connected' | 'reconnecting' | 'offline';

export interface Notice {
  id: number;
  kind: 'error' | 'info' | 'success';
  text: string;
  at: number;
}

export interface CallState {
  /** This client follows a call (its own, or one it watches). */
  active: boolean;
  /** The followed call's id and agent name. */
  id?: string | null;
  agent?: string | null;
  /** This browser's call: the PCM rates it streams at (null: watching only). */
  own: Rates | null;
  /** When it was attached here (ms, local clock). */
  since: number | null;
}

export interface ConnState {
  status: ConnStatus;
  address: string;
  portal: boolean;
  /** Commands are accepted ([remote] control). */
  control: boolean;
  /** Calls may use WebRTC. */
  webrtc: boolean;
  call: CallState;
  /** Every live call (any client's, phone calls too), oldest first. */
  calls: LiveCall[];
  /** A start_call was sent and no call (or error) came back yet. */
  starting: boolean;
  snapshot: Snapshot | null;
  /** Bumped whenever `connection.events` changes (read the list from there). */
  eventsVersion: number;
  usage: any;
  voice: any;
  settings: any;
  topics: Record<string, any>;
  notices: Notice[];
  /** The last model check's result (`checked` frame). */
  checked: any;
  /** The tool-making agent's latest news (`agent` frame). */
  agent: any;
}

type Listener = () => void;
type FrameListener = (frame: any) => void;

/** Longest event list kept for the live call (older ones are dropped). */
const MAX_EVENTS = 20_000;
const ACK_WORDS: Record<string, string> = {
  start_call: 'Starting the call…',
  end_call: 'Ending the call',
  interrupt: 'Interrupted',
  insert_event: 'Event queued',
  insert_speech: 'Speech queued',
  insert_sound: 'Sound queued',
  cache_answer: 'Answer cached',
  clear_cache: 'Cache cleared',
  add_filler: 'Adding the filler…',
  remove_filler: 'Filler removed',
  save_settings: 'Saving…',
  check_model: 'One moment…',
};

const raf: (cb: () => void) => void = typeof requestAnimationFrame === 'function' ? (cb) => requestAnimationFrame(() => cb()) : (cb) => setTimeout(cb, 16);

export class Connection {
  private ws: WebSocket | null = null;
  private listeners = new Set<Listener>();
  private frameListeners = new Map<string, Set<FrameListener>>();
  private eventListeners = new Set<(e: Stamped) => void>();
  private audioListeners = new Set<(pcm: ArrayBuffer) => void>();
  private pending = new Map<string, { resolve: (v: any) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>();
  private nextId = 1;
  private nextNotice = 1;
  private retry = 0;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private scheduled = false;
  private stopped = false;
  /** The live call's events, oldest first (see `eventsVersion`). */
  events: Stamped[] = [];
  state: ConnState;

  constructor(address = initialAddress()) {
    this.state = {
      status: 'connecting',
      address,
      portal: typeof document !== 'undefined' && isPortal(),
      control: false,
      webrtc: false,
      call: { active: false, own: null, since: null },
      calls: [],
      starting: false,
      snapshot: null,
      eventsVersion: 0,
      usage: null,
      voice: null,
      settings: null,
      topics: {},
      notices: [],
      checked: null,
      agent: null,
    };
  }

  // ── Store plumbing ──────────────────────────────────────────────────

  subscribe = (l: Listener) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };

  getState = () => this.state;

  private set(patch: Partial<ConnState>) {
    this.state = { ...this.state, ...patch };
    this.emit();
  }

  /** Tell subscribers, at most once per frame. */
  private emit() {
    if (this.scheduled) return;
    this.scheduled = true;
    raf(() => {
      this.scheduled = false;
      for (const l of this.listeners) l();
    });
  }

  /** Run `cb` for every frame of `kind` (e.g. 'webrtc_answer', 'checked', 'error', 'ack'). */
  onFrame(kind: string, cb: FrameListener) {
    if (!this.frameListeners.has(kind)) this.frameListeners.set(kind, new Set());
    this.frameListeners.get(kind)!.add(cb);
    return () => {
      this.frameListeners.get(kind)?.delete(cb);
    };
  }

  /** Run `cb` for every event of the live call, in order (also the ones replayed on attach). */
  onEvent(cb: (e: Stamped) => void) {
    this.eventListeners.add(cb);
    return () => {
      this.eventListeners.delete(cb);
    };
  }

  /** Reply audio for this browser's call (WebSocket transport): i16 LE mono PCM. */
  onAudio(cb: (pcm: ArrayBuffer) => void) {
    this.audioListeners.add(cb);
    return () => {
      this.audioListeners.delete(cb);
    };
  }

  /** The HTTP base for /api/… and /audio/… ('' when same-origin). */
  get http(): string {
    return httpBase(this.state.address);
  }

  // ── The socket ──────────────────────────────────────────────────────

  connect(address?: string) {
    if (address && address !== this.state.address) {
      remember(address);
      this.state = { ...this.state, address };
    }
    this.stopped = false;
    if (this.retryTimer) clearTimeout(this.retryTimer);
    if (this.ws) {
      this.ws.onclose = null;
      this.ws.close();
    }
    this.set({ status: this.retry ? 'reconnecting' : 'connecting' });
    let sock: WebSocket;
    try {
      sock = new WebSocket(wsUrl(this.state.address));
    } catch {
      this.scheduleReconnect();
      return;
    }
    sock.binaryType = 'arraybuffer';
    this.ws = sock;
    sock.onopen = () => {
      this.retry = 0;
      this.set({ status: 'connected' });
    };
    sock.onclose = () => {
      if (sock !== this.ws) return;
      this.ws = null;
      for (const [, p] of this.pending) {
        clearTimeout(p.timer);
        p.reject(new Error('the connection to vesperd closed'));
      }
      this.pending.clear();
      this.set({ status: 'reconnecting', call: { active: false, own: null, since: null }, calls: [], starting: false });
      this.seen.clear();
      if (this.state.portal) this.checkSession();
      if (!this.stopped) this.scheduleReconnect();
    };
    sock.onmessage = (m) => {
      if (typeof m.data !== 'string') {
        for (const l of this.audioListeners) l(m.data as ArrayBuffer);
        return;
      }
      let frame: ServerFrame;
      try {
        frame = JSON.parse(m.data);
      } catch {
        return;
      }
      this.handle(frame);
    };
  }

  /** Stop and do not reconnect (tests, leaving the page). */
  close() {
    this.stopped = true;
    if (this.retryTimer) clearTimeout(this.retryTimer);
    if (this.ws) {
      this.ws.onclose = null;
      this.ws.close();
      this.ws = null;
    }
    this.set({ status: 'offline' });
  }

  private scheduleReconnect() {
    this.retry += 1;
    const delay = Math.min(10_000, 800 * 1.6 ** Math.min(this.retry, 8));
    this.retryTimer = setTimeout(() => this.connect(), delay);
  }

  /** Behind the portal, a closed socket may mean the session ran out. */
  private checkSession() {
    fetch('/portal/me', { cache: 'no-store' })
      .then((r) => {
        if (r.status === 401) location.replace('/login');
      })
      .catch(() => {});
  }

  /** Handle one frame (public for tests). */
  handle(frame: ServerFrame) {
    switch (frame.kind) {
      case 'hello':
        this.set({ control: frame.control, webrtc: !!frame.webrtc });
        break;
      case 'idle':
        this.set({ call: { active: false, own: null, since: null } });
        break;
      case 'calls':
        this.set({ calls: frame.calls });
        this.followNew(frame.calls);
        break;
      case 'call_started':
        this.events = [];
        this.set({ call: { active: true, own: frame.audio, since: Date.now(), id: frame.id ?? null, agent: frame.agent ?? null }, starting: false, eventsVersion: this.state.eventsVersion + 1 });
        break;
      case 'call_ended':
        this.set({ call: { active: false, own: null, since: null } });
        break;
      case 'snapshot':
        this.set({ snapshot: frame.snapshot });
        break;
      case 'event': {
        const stamped: Stamped = { seq: frame.seq, t_ms: frame.t_ms, event: frame.event };
        this.events.push(stamped);
        if (this.events.length > MAX_EVENTS) this.events.splice(0, this.events.length - MAX_EVENTS);
        for (const l of this.eventListeners) l(stamped);
        this.state = { ...this.state, eventsVersion: this.state.eventsVersion + 1 };
        this.emit();
        break;
      }
      case 'usage':
        this.set({ usage: frame.usage });
        break;
      case 'voice':
        this.set({ voice: frame.voice });
        break;
      case 'settings':
        this.set({ settings: frame.settings });
        break;
      case 'checked':
        this.set({ checked: frame.check });
        break;
      case 'agent':
        this.set({ agent: frame.agent });
        break;
      case 'topic':
        this.set({ topics: { ...this.state.topics, [frame.topic]: frame.data } });
        break;
      case 'reply': {
        const key = String(frame.id);
        const p = this.pending.get(key);
        if (p) {
          clearTimeout(p.timer);
          this.pending.delete(key);
          if (frame.ok) p.resolve(frame.data);
          else p.reject(new Error(frame.error || `${frame.op} failed`));
        }
        break;
      }
      case 'ack':
        if (frame.op in ACK_WORDS) this.notify(ACK_WORDS[frame.op], 'info');
        break;
      case 'error':
        if (this.state.starting) this.set({ starting: false });
        this.notify(frame.message, 'error');
        break;
    }
    const listeners = this.frameListeners.get(frame.kind);
    if (listeners) for (const l of listeners) l(frame);
  }

  // ── Asking vesperd ──────────────────────────────────────────────────

  /** Send a command; false when not connected. */
  send(cmd: DirectorCommand | HostCommand | Record<string, unknown>): boolean {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      this.notify('Not connected to vesperd', 'error');
      return false;
    }
    if ((cmd as any).op === 'start_call') this.set({ starting: true });
    this.ws.send(JSON.stringify(cmd));
    return true;
  }

  /** Send binary audio (this browser's mic, WebSocket transport). */
  sendAudio(pcm: ArrayBuffer | ArrayBufferView) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) this.ws.send(pcm);
  }

  /** An op answered by a `reply` frame: resolves with its data, rejects with its error. */
  rpc<T = any>(op: RpcOp | string, args: Record<string, unknown> = {}, timeoutMs = 60_000): Promise<T> {
    return new Promise((resolve, reject) => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return reject(new Error('Not connected to vesperd'));
      const id = `r${this.nextId++}`;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${op}: no answer`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.ws.send(JSON.stringify({ ...args, op, id }));
    });
  }

  /** Show a short notice (errors stay longer). */
  notify(text: string, kind: Notice['kind'] = 'info') {
    const n: Notice = { id: this.nextNotice++, kind, text, at: Date.now() };
    this.set({ notices: [...this.state.notices.slice(-4), n] });
    setTimeout(() => this.dismiss(n.id), kind === 'error' ? 8_000 : 3_500);
  }

  dismiss(id: number) {
    if (this.state.notices.some((n) => n.id === id)) this.set({ notices: this.state.notices.filter((n) => n.id !== id) });
  }

  /** Follow live call `id` (null: stop following the one watched). */
  watch(id: string | null) {
    this.send({ op: 'watch', call: id });
  }

  /** Calls already offered to follow (each is followed by itself once). */
  private seen = new Set<string>();

  /** A call that just went live is followed when this client follows none
   * and starts none (as before several calls could run at once). */
  private followNew(calls: LiveCall[]) {
    const fresh = calls.filter((c) => !this.seen.has(c.id));
    for (const c of calls) this.seen.add(c.id);
    for (const id of [...this.seen]) if (!calls.some((c) => c.id === id)) this.seen.delete(id);
    const following = calls.some((c) => c.own || c.watching);
    if (!following && !this.state.starting && fresh.length && this.ws?.readyState === WebSocket.OPEN) this.watch(fresh[fresh.length - 1].id);
  }

  /** Mark the start of a call this browser asked for as over (e.g. its WebRTC failed). */
  clearStarting() {
    if (this.state.starting) this.set({ starting: false });
  }
}

/** The app's one connection. */
export const connection = new Connection();

/** Read part of the connection's state (re-renders when it changes). Select
 * fields or primitives: a selector that builds a new object every time would
 * re-render forever. */
export function useConnection<T>(selector: (s: ConnState) => T): T {
  return useSyncExternalStore(
    connection.subscribe,
    () => selector(connection.state),
    () => selector(connection.state),
  );
}

/** The live call's events and their version (re-renders as they come). */
export function useEvents(): { events: Stamped[]; version: number } {
  const version = useConnection((s) => s.eventsVersion);
  return { events: connection.events, version };
}

/** A topic vesperd keeps current (jobs, insight, agents, phone…). */
export function useTopic<T = any>(name: string): T | undefined {
  return useConnection((s) => s.topics[name]);
}
