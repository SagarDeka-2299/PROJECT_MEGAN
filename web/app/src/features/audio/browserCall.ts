// A call on this browser's microphone and speaker. It lives outside React
// (the page can be left mid-call; the audio runs on): one instance, started
// and ended by the Live page, read with `useBrowserCall()`.
//
// Audio goes over WebRTC when vesperd offers it and the viewer wants it
// (Opus over a peer connection; signalling over the one WebSocket), else over
// the WebSocket (i16 PCM both ways, resampled here, a jitter buffer, an 80 ms
// fade when a barge-in or a hold drops what is queued). A WebRTC attempt that
// does not connect starts again over the WebSocket on its own.

import { useSyncExternalStore } from 'react';
import { connection } from '../../lib/connection';
import type { Rates, Stamped } from '../../lib/protocol';
import { chimePcm, FADE_OUT_S, floatToI16, Framer, i16ToFloat, PlaybackClock, resampler } from './dsp';
import { chooseTransport, CONNECT_TIMEOUT_MS, decide, GATHER_TIMEOUT_MS, micConstraints, readWebrtcPref, type Attempt, type Signal, type Transport } from './fallback';

export type CallStage = 'idle' | 'mic' | 'starting' | 'live' | 'ending';

export interface BrowserCallState {
  stage: CallStage;
  transport: Transport | null;
  /** The flow the call was started with ('' : an open conversation). */
  flow: string | null;
  /** The agent the call is, by id ('' : the first). */
  agent: string | null;
  /** WebRTC did not work out this call: it went over the WebSocket instead. */
  fellBack: boolean;
}

type Listener = () => void;

export class BrowserCall {
  state: BrowserCallState = { stage: 'idle', transport: null, flow: null, agent: null, fellBack: false };
  private listeners = new Set<Listener>();
  private stream: MediaStream | null = null;
  private ctx: AudioContext | null = null;
  private node: ScriptProcessorNode | null = null;
  private pc: RTCPeerConnection | null = null;
  private remote: HTMLAudioElement | null = null;
  private bus: GainNode | null = null;
  private sources = new Set<AudioBufferSourceNode>();
  private clock: PlaybackClock | null = null;
  private up: ((x: Float32Array) => Float32Array) | null = null;
  private outRate = 0;
  private attempt: Attempt | null = null;
  private timers: ReturnType<typeof setTimeout>[] = [];
  private offs: (() => void)[] = [];
  /** Set while one attempt is ended to start the next (its call_ended is expected). */
  private restarting: (() => void) | null = null;
  private told = false;

  subscribe = (l: Listener) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };
  getState = () => this.state;
  private set(patch: Partial<BrowserCallState>) {
    this.state = { ...this.state, ...patch };
    for (const l of this.listeners) l();
  }

  /** Start a call (`flow`: a saved flow's name, or '' for the agent's own;
   * `agent`: an agent's id, or '' for the first). */
  async start(flow: string, preferWebrtc = readWebrtcPref(), agent = '') {
    if (this.state.stage !== 'idle') return;
    if (connection.state.status !== 'connected') return connection.notify('Not connected to vesperd', 'error');
    this.told = false;
    this.set({ stage: 'mic', transport: null, flow, agent, fellBack: false });
    try {
      await this.openMic();
    } catch (e) {
      this.cleanup();
      return connection.notify(`Microphone: ${(e as Error).message}`, 'error');
    }
    this.listen();
    const transport = chooseTransport({ prefer: preferWebrtc, offered: connection.state.webrtc, supported: typeof RTCPeerConnection === 'function' });
    if (transport === 'webrtc') await this.startWebrtc();
    else this.startWebsocket();
  }

  /** End the call (or the attempt to start one). */
  end() {
    const { stage } = this.state;
    if (stage === 'idle' || stage === 'ending') return;
    if (connection.state.call.active && connection.state.call.own) {
      this.set({ stage: 'ending' });
      connection.send({ op: 'end_call' });
      this.later(() => this.state.stage === 'ending' && this.cleanup(), 4_000);
    } else {
      if (connection.state.starting) connection.send({ op: 'end_call' });
      this.cleanup();
    }
  }

  // ── The microphone ────────────────────────────────────────────────────

  private async openMic() {
    if (!navigator.mediaDevices?.getUserMedia) throw new Error('the browser allows it only on a secure page: open the app from localhost or over HTTPS');
    this.stream = await navigator.mediaDevices.getUserMedia(micConstraints(connection.state.settings?.vad?.browser_noise_suppression));
    if (this.state.stage === 'idle') {
      // Ended while the browser asked.
      this.stream.getTracks().forEach((t) => t.stop());
      this.stream = null;
      throw new Error('cancelled');
    }
    this.ctx = new AudioContext();
    await this.ctx.resume().catch(() => {});
    this.bus = this.newBus();
  }

  private newBus(): GainNode {
    const g = this.ctx!.createGain();
    g.connect(this.ctx!.destination);
    return g;
  }

  // ── Listening to vesperd ──────────────────────────────────────────────

  private listen() {
    this.offs.push(
      connection.onFrame('call_started', () => this.onCallStarted()),
      connection.onFrame('call_ended', () => this.onCallEnded()),
      connection.onFrame('webrtc_answer', (f) => this.onAnswer(f.sdp)),
      connection.onFrame('error', (f) => this.signal({ kind: 'error', message: String(f.message ?? '') })),
      connection.onEvent((e) => this.onEvent(e)),
      connection.onAudio((pcm) => this.play(pcm)),
      connection.subscribe(() => {
        if (connection.state.status !== 'connected' && this.state.stage !== 'idle') {
          this.cleanup();
          connection.notify('The connection to vesperd dropped: the call ended', 'error');
        }
      }),
    );
    const leave = (e: BeforeUnloadEvent) => {
      if (this.state.stage !== 'idle') {
        e.preventDefault();
        e.returnValue = '';
      }
    };
    window.addEventListener('beforeunload', leave);
    this.offs.push(() => window.removeEventListener('beforeunload', leave));
  }

  private onCallStarted() {
    const own = connection.state.call.own;
    if (!own || !this.attempt || (this.state.stage !== 'starting' && this.state.stage !== 'mic')) return;
    if (this.attempt.transport === 'websocket') {
      this.stream_(own);
      this.goLive();
    } else if (this.attempt.connected) this.goLive();
  }

  private onCallEnded() {
    if (this.restarting) {
      const go = this.restarting;
      this.restarting = null;
      go();
      return;
    }
    if (this.state.stage !== 'idle') this.cleanup();
  }

  private onEvent(e: Stamped) {
    const t = e.event.type;
    if (t === 'barge_in' || t === 'playback_held') this.flush();
  }

  private signal(s: Signal) {
    if (!this.attempt || this.state.stage === 'idle' || this.state.stage === 'ending') return;
    // Before the call is up, any other error ends the attempt (vesperd refused it).
    if (s.kind === 'error' && this.state.stage === 'live' && !/^webrtc:/i.test(s.message)) return;
    const what = decide(this.attempt, s);
    if (what === 'fallback') this.fallback();
    else if (what === 'end') {
      if (this.state.stage === 'live' && connection.state.call.own) this.end();
      else this.cleanup();
    }
  }

  private goLive() {
    if (this.state.stage === 'live') return;
    this.set({ stage: 'live' });
    this.chime();
  }

  // ── Over the WebSocket ────────────────────────────────────────────────

  private startWebsocket() {
    this.attempt = { transport: 'websocket', connected: false };
    this.set({ stage: 'starting', transport: 'websocket' });
    if (!connection.send({ op: 'start_call', flow: this.state.flow || undefined, agent: this.state.agent || undefined })) this.cleanup();
  }

  /** Stream the mic at the call's input rate (40 ms frames); play the reply at its output rate. */
  private stream_(rates: Rates) {
    const ctx = this.ctx;
    const stream = this.stream;
    if (!ctx || !stream) return;
    const down = resampler(ctx.sampleRate, rates.input_rate);
    const framer = new Framer(Math.round(rates.input_rate * 0.04));
    this.outRate = rates.output_rate;
    this.up = resampler(rates.output_rate, ctx.sampleRate);
    this.clock = new PlaybackClock(ctx.sampleRate);
    // ScriptProcessorNode is deprecated but needs no module file (the app is one self-contained page).
    const node = ctx.createScriptProcessor(2048, 1, 1);
    ctx.createMediaStreamSource(stream).connect(node);
    const mute = ctx.createGain();
    mute.gain.value = 0;
    node.connect(mute);
    mute.connect(ctx.destination); // keeps the tap pulled; it outputs nothing
    node.onaudioprocess = (e) => {
      for (const f of framer.push(down(e.inputBuffer.getChannelData(0)))) connection.sendAudio(floatToI16(f));
    };
    this.node = node;
  }

  /** One reply chunk (20 ms), resampled as one continuous stream and butted to the last on exact sample positions. */
  private play(pcm: ArrayBuffer) {
    const ctx = this.ctx;
    if (!ctx || !this.up || !this.clock || !this.bus || this.attempt?.transport !== 'websocket') return;
    const y = this.up(i16ToFloat(pcm));
    if (!y.length) return;
    const b = ctx.createBuffer(1, y.length, ctx.sampleRate);
    b.copyToChannel(y as Float32Array<ArrayBuffer>, 0);
    const src = ctx.createBufferSource();
    src.buffer = b;
    src.connect(this.bus);
    src.start(this.clock.schedule(y.length, ctx.currentTime));
    this.sources.add(src);
    src.onended = () => this.sources.delete(src);
  }

  /** Drop what is queued, fading it out (a barge-in, a hold: a resume resends from the cut). */
  private flush() {
    const ctx = this.ctx;
    const old = this.bus;
    if (!ctx || !old || !this.clock) return;
    const t = ctx.currentTime;
    old.gain.setValueAtTime(old.gain.value, t);
    old.gain.linearRampToValueAtTime(0, t + FADE_OUT_S);
    for (const s of this.sources) {
      try {
        s.stop(t + FADE_OUT_S);
      } catch {
        /* already stopped */
      }
    }
    setTimeout(() => old.disconnect(), FADE_OUT_S * 1000 + 50);
    this.bus = this.newBus(); // what comes next (a resume, a new reply) plays at full level
    this.sources.clear();
    this.clock.reset();
    if (this.outRate) this.up = resampler(this.outRate, ctx.sampleRate);
  }

  // ── Over WebRTC ───────────────────────────────────────────────────────

  private async startWebrtc() {
    this.attempt = { transport: 'webrtc', connected: false };
    this.set({ stage: 'starting', transport: 'webrtc' });
    const attempt = this.attempt;
    try {
      const pc = new RTCPeerConnection({ iceServers: [], bundlePolicy: 'max-bundle' });
      this.pc = pc;
      for (const track of this.stream!.getAudioTracks()) pc.addTrack(track, this.stream!);
      pc.ontrack = (e) => {
        const el = this.remote ?? new Audio();
        el.autoplay = true;
        el.srcObject = e.streams[0] ?? new MediaStream([e.track]);
        this.remote = el;
        void el.play().catch(() => {});
      };
      pc.onconnectionstatechange = () => {
        if (this.pc !== pc || this.attempt !== attempt) return;
        const s = pc.connectionState;
        if (s === 'connected') {
          attempt.connected = true;
          if (connection.state.call.active && connection.state.call.own) this.goLive();
        } else if (s === 'failed' || s === 'closed') this.signal({ kind: 'peer_failed' });
      };
      await pc.setLocalDescription(await pc.createOffer());
      // ICE-lite: send the offer with every candidate, once gathering is done (or after a while).
      await new Promise<void>((resolve) => {
        if (pc.iceGatheringState === 'complete') return resolve();
        const done = () => pc.iceGatheringState === 'complete' && resolve();
        pc.addEventListener('icegatheringstatechange', done);
        this.later(resolve, GATHER_TIMEOUT_MS);
      });
      if (this.attempt !== attempt || this.state.stage !== 'starting') return;
      if (!connection.send({ op: 'start_call', flow: this.state.flow || undefined, agent: this.state.agent || undefined, webrtc: { sdp: pc.localDescription!.sdp } })) return this.cleanup();
      this.later(() => this.attempt === attempt && !attempt.connected && this.signal({ kind: 'timeout' }), CONNECT_TIMEOUT_MS);
    } catch (e) {
      if (this.attempt === attempt) this.signal({ kind: 'error', message: `webrtc: ${(e as Error).message}` });
    }
  }

  private onAnswer(sdp: string) {
    const pc = this.pc;
    if (!pc || this.attempt?.transport !== 'webrtc') return;
    pc.setRemoteDescription({ type: 'answer', sdp }).catch((e) => this.signal({ kind: 'error', message: `webrtc: ${(e as Error).message}` }));
  }

  /** WebRTC did not connect: close it and start again over the WebSocket (said once). */
  private fallback() {
    this.closePeer();
    this.attempt = null;
    if (!this.told) {
      this.told = true;
      connection.notify('WebRTC could not connect: the call goes over the WebSocket instead', 'info');
    }
    this.set({ fellBack: true, transport: 'websocket' });
    if (connection.state.call.active && connection.state.call.own) {
      // The attempt's call is up (without audio): end it, then start again.
      this.restarting = () => this.startWebsocket();
      connection.send({ op: 'end_call' });
      this.later(() => {
        if (this.restarting) {
          this.restarting = null;
          this.startWebsocket();
        }
      }, 3_000);
    } else {
      connection.clearStarting();
      this.startWebsocket();
    }
  }

  private closePeer() {
    if (this.pc) {
      this.pc.onconnectionstatechange = null;
      this.pc.ontrack = null;
      this.pc.close();
      this.pc = null;
    }
    if (this.remote) {
      this.remote.pause();
      this.remote.srcObject = null;
      this.remote = null;
    }
  }

  // ── The rest ──────────────────────────────────────────────────────────

  /** The start-of-call chime, on this browser only. */
  private chime() {
    const ctx = this.ctx;
    if (!ctx) return;
    const pcm = chimePcm(ctx.sampleRate, 0.45);
    const b = ctx.createBuffer(1, pcm.length, ctx.sampleRate);
    const ch = b.getChannelData(0);
    for (let i = 0; i < pcm.length; i++) ch[i] = (pcm[i] / 32768) * 0.6;
    const src = ctx.createBufferSource();
    src.buffer = b;
    src.connect(ctx.destination);
    src.start();
  }

  private later(cb: () => void, ms: number) {
    this.timers.push(setTimeout(cb, ms));
  }

  private cleanup() {
    for (const t of this.timers) clearTimeout(t);
    this.timers = [];
    for (const off of this.offs) off();
    this.offs = [];
    this.restarting = null;
    this.closePeer();
    if (this.node) {
      this.node.onaudioprocess = null;
      this.node.disconnect();
      this.node = null;
    }
    this.stream?.getTracks().forEach((t) => t.stop());
    this.stream = null;
    this.sources.clear();
    void this.ctx?.close().catch(() => {});
    this.ctx = null;
    this.bus = null;
    this.up = null;
    this.clock = null;
    this.attempt = null;
    connection.clearStarting();
    this.set({ stage: 'idle', transport: null });
  }
}

/** The app's browser call. */
export const browserCall = new BrowserCall();

export function useBrowserCall(): BrowserCallState {
  return useSyncExternalStore(browserCall.subscribe, browserCall.getState, browserCall.getState);
}
