// A saved call's recording (call.wav): channel 1 the mic, 2 VESPER as heard,
// and with voice isolation 3 the isolated voice, 4 what went to STT (older
// calls had six channels, what went to STT the last). Played through a gain
// per track so any can be heard or silenced. Outside React: the views read
// the playhead every frame (`currentMs()`), and subscribe for the rest.

import type { Span } from '../timeline/model';

export interface Track {
  /** 0-based channel in the file. */
  ch: number;
  name: string;
  /** CSS variable of its colour. */
  hue: string;
}

const TRACKS: Track[] = [
  { ch: 0, name: 'Mic', hue: '--voice-user' },
  { ch: 2, name: 'Isolated voice', hue: '--chart-2' },
  { ch: 3, name: 'Sent to STT', hue: '--chart-8' },
  { ch: 1, name: 'VESPER', hue: '--voice-agent' },
];
const OLDER_TRACKS: Track[] = [
  { ch: 0, name: 'Mic', hue: '--voice-user' },
  { ch: 5, name: 'Sent to STT', hue: '--chart-8' },
  { ch: 1, name: 'VESPER', hue: '--voice-agent' },
];
/** All but the mic and VESPER start silenced: what came in, and VESPER. */
export const QUIET_CHANNELS = [2, 3, 4, 5];

/** The tracks a recording with `channels` channels has, in the order shown. */
export function tracksFor(channels: number): Track[] {
  return (channels > 4 ? OLDER_TRACKS : TRACKS).filter((t) => t.ch < channels);
}

/** Peak per bucket (`n` buckets), 0..1 before normalising. */
export function peaks(x: Float32Array, n: number): number[] {
  const step = Math.max(1, Math.floor(x.length / n));
  const out: number[] = new Array(n).fill(0);
  for (let i = 0; i < n; i++) {
    let m = 0;
    for (let j = i * step, e = Math.min(x.length, j + step); j < e; j++) {
      const v = Math.abs(x[j]);
      if (v > m) m = v;
    }
    out[i] = m;
  }
  return out;
}

/** Peaks of every track on one scale, perceptual (square root: quiet parts stay visible). */
export function normalise(lanes: number[][]): number[][] {
  let top = 1e-4;
  for (const l of lanes) for (const v of l) if (v > top) top = v;
  return lanes.map((l) => l.map((v) => Math.sqrt(v / top)));
}

/** Where a channel has sound (10 ms steps): runs of audio, gaps under 250 ms joined, blips under 60 ms dropped — as Playback spans. */
export function heardRuns(x: Float32Array, rate: number): Span[] {
  const step = Math.max(1, Math.round(rate / 100));
  const runs: [number, number][] = [];
  let on: number | null = null;
  let last = 0;
  for (let i = 0; i + step <= x.length; i += step) {
    let e = 0;
    for (let j = i; j < i + step; j++) e += x[j] * x[j];
    const loud = Math.sqrt(e / step) > 0.006;
    const ms = (i / rate) * 1000;
    if (loud) {
      if (on === null || ms - last > 250) {
        if (on !== null && last - on >= 60) runs.push([on, last]);
        on = ms;
      }
      last = ms + 10;
    }
  }
  if (on !== null && last - on >= 60) runs.push([on, last]);
  return runs.map(([a, b]) => ({ row: 'play', a, b, last: b, label: 'VESPER heard (from the recording)', kind: '' }));
}

export type LoadState = 'idle' | 'loading' | 'ready' | 'none' | 'error';

/** The player for one recording at a time. */
export class RecordingPlayback {
  audio: HTMLAudioElement | null = typeof Audio === 'function' ? new Audio() : null;
  state: LoadState = 'idle';
  tracks: Track[] = [];
  lanes: number[][] = [];
  heard: Span[] | null = null;
  muted = new Set<number>(QUIET_CHANNELS);
  duration = 0;
  /** Bumped on every change a view shows (not the playhead). */
  version = 0;
  private url: string | null = null;
  private blob: string | null = null;
  private ctx: AudioContext | null = null;
  private gains: GainNode[] | null = null;
  private listeners = new Set<() => void>();
  private tickers = new Set<() => void>();
  private raf = 0;

  constructor() {
    if (this.audio) {
      this.audio.onended = () => this.changed();
      this.audio.onpause = () => this.changed();
      this.audio.onplay = () => {
        this.changed();
        this.loop();
      };
      this.audio.onseeked = () => this.tick();
    }
  }

  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };
  /** Called every frame while playing, and on every seek. */
  onTick(l: () => void) {
    this.tickers.add(l);
    return () => {
      this.tickers.delete(l);
    };
  }
  getVersion = () => this.version;
  private changed() {
    this.version++;
    for (const l of this.listeners) l();
  }
  private tick() {
    for (const l of this.tickers) l();
  }
  private loop() {
    cancelAnimationFrame(this.raf);
    const f = () => {
      this.tick();
      if (this.playing) this.raf = requestAnimationFrame(f);
    };
    this.raf = requestAnimationFrame(f);
  }

  get playing(): boolean {
    return !!this.audio && !this.audio.paused && !this.audio.ended;
  }
  currentMs(): number {
    return (this.audio?.currentTime ?? 0) * 1000;
  }

  /** Load the recording at `src` (null: this call has none). */
  async load(src: string | null) {
    this.unload();
    this.url = src;
    if (!src) {
      this.state = 'none';
      return this.changed();
    }
    this.state = 'loading';
    this.changed();
    try {
      const r = await fetch(src, { cache: 'no-store' });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const bytes = await r.arrayBuffer();
      if (this.url !== src) return;
      const buf = await new OfflineAudioContext(2, 1, 16000).decodeAudioData(bytes.slice(0));
      if (this.url !== src) return;
      if (buf.duration < 0.3) {
        this.state = 'none';
        return this.changed();
      }
      this.tracks = tracksFor(buf.numberOfChannels);
      this.muted = new Set(QUIET_CHANNELS);
      this.lanes = normalise(this.tracks.map((t) => peaks(buf.getChannelData(t.ch), 1600)));
      this.heard = buf.numberOfChannels > 1 ? heardRuns(buf.getChannelData(1), buf.sampleRate) : null;
      this.duration = buf.duration;
      this.blob = URL.createObjectURL(new Blob([bytes], { type: 'audio/wav' }));
      if (this.audio) this.audio.src = this.blob;
      this.state = 'ready';
      this.changed();
      this.tick();
    } catch {
      if (this.url === src) {
        this.state = 'error';
        this.changed();
      }
    }
  }

  unload() {
    this.audio?.pause();
    if (this.audio) this.audio.removeAttribute('src');
    if (this.blob) URL.revokeObjectURL(this.blob);
    this.blob = null;
    this.url = null;
    this.state = 'idle';
    this.tracks = [];
    this.lanes = [];
    this.heard = null;
    this.duration = 0;
    this.tick();
  }

  /** Each track through its own gain (built on the first play: it needs a click). */
  private graph() {
    if (this.gains || !this.audio || typeof AudioContext !== 'function') return;
    try {
      const ctx = new AudioContext();
      const src = ctx.createMediaElementSource(this.audio);
      const split = ctx.createChannelSplitter(6);
      src.connect(split);
      this.gains = [0, 1, 2, 3, 4, 5].map((ch) => {
        const g = ctx.createGain();
        split.connect(g, ch);
        g.connect(ctx.destination);
        return g;
      });
      this.ctx = ctx;
      this.applyMute();
    } catch {
      /* plays all channels mixed */
    }
  }

  private applyMute() {
    this.gains?.forEach((g, ch) => (g.gain.value = this.muted.has(ch) ? 0 : 1));
  }

  play() {
    if (this.state !== 'ready' || !this.audio) return;
    this.graph();
    void this.ctx?.resume();
    void this.audio.play().catch(() => this.changed());
  }
  pause() {
    this.audio?.pause();
  }
  toggle() {
    if (this.playing) this.pause();
    else this.play();
  }
  /** Jump to `ms` (and play, if asked). */
  seek(ms: number, andPlay = false) {
    if (this.state !== 'ready' || !this.audio) return;
    this.audio.currentTime = Math.max(0, Math.min(ms / 1000, this.duration));
    this.tick();
    if (andPlay && !this.playing) this.play();
  }
  /** Hear or silence track `ch`. */
  toggleTrack(ch: number) {
    if (this.muted.has(ch)) this.muted.delete(ch);
    else this.muted.add(ch);
    this.applyMute();
    this.changed();
  }

  dispose() {
    cancelAnimationFrame(this.raf);
    this.unload();
    void this.ctx?.close().catch(() => {});
    this.ctx = null;
    this.gains = null;
    this.listeners.clear();
    this.tickers.clear();
  }
}
