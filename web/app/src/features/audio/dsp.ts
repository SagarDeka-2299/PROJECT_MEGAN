// Audio maths for browser calls, free of any browser API (so it is tested):
// resampling, PCM conversion, framing, playback scheduling, and the chime.

/**
 * A band-limited (windowed-sinc) resampler, continuous across chunks: smooth
 * on the way up (no "fizz" of mirrored highs, as linear interpolation leaves)
 * and alias-free on the way down. Its delay is `taps` samples of the slower
 * side (~1 ms). Feed it chunks; it returns what it can produce so far.
 */
export function resampler(from: number, to: number, taps = 16): (x: Float32Array | number[]) => Float32Array {
  const step = from / to;
  const fc = Math.min(1, to / from);
  const half = Math.ceil(taps / fc);
  const RES = 256;
  const table = new Float32Array(half * RES + 2); // kernel(d) for d in [0, half]
  for (let i = 0; i < table.length; i++) {
    const d = i / RES;
    const x = Math.PI * fc * d;
    table[i] = d >= half ? 0 : (d === 0 ? fc : (fc * Math.sin(x)) / x) * (0.5 + 0.5 * Math.cos((Math.PI * d) / half));
  }
  const kernel = (d: number) => {
    const p = Math.abs(d) * RES;
    const i = p | 0;
    return table[i] + (table[i + 1] - table[i]) * (p - i);
  };
  let buf = new Float32Array(half); // `half` samples of silence as history
  let t = half;
  return (x) => {
    const b = new Float32Array(buf.length + x.length);
    b.set(buf);
    b.set(x, buf.length);
    const out: number[] = [];
    for (; t + half < b.length; t += step) {
      const c = Math.floor(t);
      let acc = 0;
      for (let k = c - half + 1; k <= c + half; k++) acc += b[k] * kernel(t - k);
      out.push(acc);
    }
    const keep = Math.floor(t) - half; // drop what no future output needs
    buf = b.slice(keep);
    t -= keep;
    return Float32Array.from(out);
  };
}

/** Float samples (−1..1) to i16 LE PCM, clipped. */
export function floatToI16(x: ArrayLike<number>): Int16Array {
  const out = new Int16Array(x.length);
  for (let i = 0; i < x.length; i++) {
    const v = Math.max(-1, Math.min(1, x[i]));
    out[i] = v < 0 ? Math.round(v * 32768) : Math.round(v * 32767);
  }
  return out;
}

/** i16 LE PCM bytes to float samples (−1..1). */
export function i16ToFloat(bytes: ArrayBuffer): Float32Array {
  const i16 = new Int16Array(bytes, 0, Math.floor(bytes.byteLength / 2));
  const out = new Float32Array(i16.length);
  for (let i = 0; i < i16.length; i++) out[i] = i16[i] / 32768;
  return out;
}

/** Collects samples and hands out fixed-size frames (the mic is sent in 40 ms frames). */
export class Framer {
  private buf: Float32Array;
  private len = 0;
  constructor(readonly size: number) {
    this.buf = new Float32Array(size * 4);
  }
  /** Add samples; returns the whole frames now ready. */
  push(x: ArrayLike<number>): Float32Array[] {
    if (this.len + x.length > this.buf.length) {
      const b = new Float32Array(Math.max(this.buf.length * 2, this.len + x.length));
      b.set(this.buf.subarray(0, this.len));
      this.buf = b;
    }
    this.buf.set(x as ArrayLike<number>, this.len);
    this.len += x.length;
    const out: Float32Array[] = [];
    let o = 0;
    while (this.len - o >= this.size) {
      out.push(this.buf.slice(o, o + this.size));
      o += this.size;
    }
    if (o) {
      this.buf.copyWithin(0, o, this.len);
      this.len -= o;
    }
    return out;
  }
  get pending() {
    return this.len;
  }
}

/**
 * Where reply chunks go on the audio clock: butted together on exact sample
 * positions (one continuous stream, no glitch at chunk edges), with a jitter
 * buffer refilled whenever playback ran dry.
 */
export class PlaybackClock {
  /** The next chunk's start, in samples of the device rate (0: nothing queued). */
  next = 0;
  constructor(
    readonly rate: number,
    /** Lead given when (re)starting, seconds. */
    readonly lead = 0.12,
    /** Below this much queued, playback counts as run dry, seconds. */
    readonly low = 0.02,
  ) {}
  /** The start (seconds) of a chunk of `samples` arriving at `now` (seconds, the audio clock). */
  schedule(samples: number, now: number): number {
    const nowS = Math.ceil(now * this.rate);
    if (this.next < nowS + this.rate * this.low) this.next = nowS + Math.round(this.rate * this.lead); // (re)fill the jitter buffer
    const at = this.next / this.rate;
    this.next += samples;
    return at;
  }
  /** Queued audio still to play at `now` (seconds). */
  queued(now: number): number {
    return Math.max(0, this.next / this.rate - now);
  }
  reset() {
    this.next = 0;
  }
}

/** The fade a flush (barge-in, hold) leaves instead of a click, seconds. */
export const FADE_OUT_S = 0.08;

/** The chime (two partials, a soft attack, a long decay) as i16 PCM at `rate`. */
export function chimePcm(rate = 16000, seconds = 0.45): Int16Array {
  const n = Math.round(rate * seconds);
  const buf = new Int16Array(n);
  for (let i = 0; i < n; i++) {
    const env = Math.min(1, i / (rate / 40)) * Math.exp(-i / (rate * 0.18));
    buf[i] = Math.round((0.28 * 32767 * env * (Math.sin((2 * Math.PI * 880 * i) / rate) + 0.5 * Math.sin((2 * Math.PI * 1320 * i) / rate))) / 1.5);
  }
  return buf;
}

/** Bytes as base64 (chunked, so large buffers do not overflow the call stack). */
export function base64(bytes: Uint8Array): string {
  let bin = '';
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

/** The chime for `insert_sound`: i16 LE mono at 16 kHz, base64. */
export function chimeBase64(): { pcm_base64: string; sample_rate: number } {
  const pcm = chimePcm(16000);
  return { pcm_base64: base64(new Uint8Array(pcm.buffer)), sample_rate: 16000 };
}

/** RMS of samples. */
export function rms(x: ArrayLike<number>): number {
  let e = 0;
  for (let i = 0; i < x.length; i++) e += x[i] * x[i];
  return x.length ? Math.sqrt(e / x.length) : 0;
}

/** A level (RMS) in dBFS, floored at −60. */
export function dbfs(level: number): number {
  return Math.max(-60, 20 * Math.log10(level + 1e-9));
}
