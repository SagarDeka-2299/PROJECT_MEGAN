import { base64, chimeBase64, chimePcm, dbfs, floatToI16, Framer, i16ToFloat, PlaybackClock, resampler, rms } from './dsp';
import { chooseTransport, decide, micConstraints, readWebrtcPref, writeWebrtcPref } from './fallback';
import { heardRuns, normalise, peaks, tracksFor } from './recording';

const sine = (n: number, rate: number, hz: number) => Float32Array.from({ length: n }, (_, i) => Math.sin((2 * Math.PI * hz * i) / rate));

/** The dominant frequency, by counting rising zero crossings. */
function freq(x: Float32Array, rate: number) {
  let c = 0;
  for (let i = 1; i < x.length; i++) if (x[i - 1] < 0 && x[i] >= 0) c++;
  return (c * rate) / x.length;
}

describe('resampler', () => {
  it('produces the rate ratio of samples, continuously across chunks', () => {
    const r = resampler(48000, 16000);
    let out = 0;
    for (let k = 0; k < 50; k++) out += r(new Float32Array(960)).length; // 50 × 20 ms
    expect(Math.abs(out - 16000)).toBeLessThan(40); // minus the filter's delay
  });
  it('keeps a tone’s pitch and level going up and down', () => {
    const down = resampler(48000, 16000)(sine(48000, 48000, 440));
    expect(freq(down.slice(200), 16000)).toBeCloseTo(440, -1);
    expect(rms(down.slice(200))).toBeCloseTo(Math.SQRT1_2, 1);
    const up = resampler(16000, 48000)(sine(16000, 16000, 1000));
    expect(freq(up.slice(600), 48000)).toBeCloseTo(1000, -1);
    expect(rms(up.slice(600))).toBeCloseTo(Math.SQRT1_2, 1);
  });
  it('removes what the lower rate cannot carry', () => {
    const down = resampler(48000, 16000)(sine(48000, 48000, 12000)); // above 8 kHz Nyquist
    expect(rms(down.slice(200))).toBeLessThan(0.05);
  });
});

describe('PCM', () => {
  it('converts and clips', () => {
    expect(Array.from(floatToI16([0, 1, -1, 2, -2, 0.5]))).toEqual([0, 32767, -32768, 32767, -32768, 16384]);
    const back = i16ToFloat(new Int16Array([16384, -32768]).buffer);
    expect(Array.from(back)).toEqual([0.5, -1]);
  });
  it('hands out whole frames and keeps the rest', () => {
    const f = new Framer(640);
    expect(f.push(new Float32Array(500))).toHaveLength(0);
    const out = f.push(Float32Array.from({ length: 900 }, (_, i) => i));
    expect(out).toHaveLength(2);
    expect(out[1][0]).toBe(140); // 640 − 500
    expect(f.pending).toBe(120);
  });
});

describe('PlaybackClock', () => {
  it('starts with a jitter buffer and butts chunks together', () => {
    const c = new PlaybackClock(48000);
    expect(c.schedule(960, 1)).toBeCloseTo(1.12, 6);
    expect(c.schedule(960, 1.005)).toBeCloseTo(1.14, 6);
    expect(c.queued(1.005)).toBeCloseTo(0.155, 6);
  });
  it('refills the buffer after running dry, and starts over after a flush', () => {
    const c = new PlaybackClock(48000);
    c.schedule(960, 1);
    expect(c.schedule(960, 1.5)).toBeCloseTo(1.62, 6); // ran dry: lead again
    c.reset();
    expect(c.schedule(960, 2)).toBeCloseTo(2.12, 6);
  });
});

describe('chime', () => {
  it('is 0.45 s at 16 kHz, soft at the start, and encodes to base64', () => {
    const pcm = chimePcm(16000);
    expect(pcm.length).toBe(7200);
    expect(Math.abs(pcm[0])).toBe(0);
    expect(Math.max(...Array.from(pcm).map(Math.abs))).toBeLessThan(32767 * 0.3);
    const c = chimeBase64();
    expect(c.sample_rate).toBe(16000);
    expect(atob(c.pcm_base64).length).toBe(14400);
    expect(base64(new Uint8Array([104, 105]))).toBe('aGk=');
  });
  it('measures levels in dBFS', () => {
    expect(dbfs(1)).toBeCloseTo(0);
    expect(dbfs(0)).toBe(-60);
  });
});

describe('WebRTC fallback', () => {
  it('uses WebRTC only when wanted, offered and supported', () => {
    expect(chooseTransport({ prefer: true, offered: true, supported: true })).toBe('webrtc');
    expect(chooseTransport({ prefer: true, offered: false, supported: true })).toBe('websocket');
    expect(chooseTransport({ prefer: false, offered: true, supported: true })).toBe('websocket');
    expect(chooseTransport({ prefer: true, offered: true, supported: false })).toBe('websocket');
  });
  it('falls back when WebRTC never connected', () => {
    const a = { transport: 'webrtc' as const, connected: false };
    expect(decide(a, { kind: 'timeout' })).toBe('fallback');
    expect(decide(a, { kind: 'peer_failed' })).toBe('fallback');
    expect(decide(a, { kind: 'error', message: 'webrtc: not enabled on this server' })).toBe('fallback');
    expect(decide(a, { kind: 'error', message: 'control is off' })).toBe('end');
  });
  it('ends a call whose WebRTC was up and then went', () => {
    const a = { transport: 'webrtc' as const, connected: true };
    expect(decide(a, { kind: 'error', message: 'webrtc: the audio connection closed' })).toBe('end');
    expect(decide(a, { kind: 'peer_failed' })).toBe('end');
    expect(decide(a, { kind: 'timeout' })).toBe('ignore');
  });
  it('over the WebSocket ignores the previous attempt’s echoes', () => {
    const a = { transport: 'websocket' as const, connected: false };
    expect(decide(a, { kind: 'error', message: 'webrtc: the audio connection closed' })).toBe('ignore');
    expect(decide(a, { kind: 'timeout' })).toBe('ignore');
    expect(decide(a, { kind: 'error', message: 'a call is already running' })).toBe('end');
  });
  it('remembers the choice, and asks the mic for the classic constraints', () => {
    writeWebrtcPref(false);
    expect(readWebrtcPref()).toBe(false);
    writeWebrtcPref(true);
    expect(readWebrtcPref()).toBe(true);
    expect(micConstraints(false)).toEqual({ audio: { echoCancellation: true, autoGainControl: false, noiseSuppression: false, channelCount: 1 } });
    expect((micConstraints(undefined).audio as MediaTrackConstraints).noiseSuppression).toBe(true);
  });
});

describe('recording', () => {
  it('lists the tracks a file has', () => {
    expect(tracksFor(2).map((t) => t.name)).toEqual(['Mic', 'VESPER']);
    expect(tracksFor(4).map((t) => t.ch)).toEqual([0, 2, 3, 1]);
    expect(tracksFor(6).map((t) => t.name)).toEqual(['Mic', 'Sent to STT', 'VESPER']);
  });
  it('finds where VESPER was heard: gaps joined, blips dropped', () => {
    const rate = 1000;
    const x = new Float32Array(3000);
    x.fill(0.5, 100, 400); // 300 ms
    x.fill(0.5, 500, 700); // 100 ms gap → joined
    x.fill(0.5, 1500, 1530); // a 30 ms blip → dropped
    x.fill(0.5, 2000, 2200);
    const runs = heardRuns(x, rate).map((s) => [s.a, s.b]);
    expect(runs).toEqual([
      [100, 700],
      [2000, 2200],
    ]);
  });
  it('peaks per bucket on one perceptual scale', () => {
    const p = peaks(Float32Array.from([0, 0.25, -1, 0.5]), 2);
    expect(p).toEqual([0.25, 1]);
    expect(normalise([[0.25, 1]])[0]).toEqual([0.5, 1]);
  });
});
