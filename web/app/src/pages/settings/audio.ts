// Audio helpers for Settings: the voice recording (16 kHz mono), its WAV
// preview, the bytes vesperd takes, and playing a voice sample it made.

export const RATE = 16_000;

/** A playable WAV (16-bit mono) of float samples at `rate`. */
export function wavBlob(pcm: Float32Array, rate = RATE): Blob {
  const n = pcm.length;
  const d = new DataView(new ArrayBuffer(44 + n * 2));
  const w = (o: number, t: string) => [...t].forEach((c, i) => d.setUint8(o + i, c.charCodeAt(0)));
  w(0, 'RIFF');
  d.setUint32(4, 36 + n * 2, true);
  w(8, 'WAVE');
  w(12, 'fmt ');
  d.setUint32(16, 16, true);
  d.setUint16(20, 1, true);
  d.setUint16(22, 1, true);
  d.setUint32(24, rate, true);
  d.setUint32(28, rate * 2, true);
  d.setUint16(32, 2, true);
  d.setUint16(34, 16, true);
  w(36, 'data');
  d.setUint32(40, n * 2, true);
  for (let i = 0; i < n; i++) d.setInt16(44 + i * 2, Math.max(-1, Math.min(1, pcm[i])) * 0x7fff, true);
  return new Blob([d], { type: 'audio/wav' });
}

/** Float samples as base64 i16 LE (what `enroll` takes). */
export function base64I16(pcm: Float32Array): string {
  const i16 = new Int16Array(pcm.length);
  for (let i = 0; i < pcm.length; i++) i16[i] = Math.max(-1, Math.min(1, pcm[i])) * 0x7fff;
  const bytes = new Uint8Array(i16.buffer);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

/** Any audio file, as 16 kHz mono float samples. */
export async function decodeFile(file: Blob): Promise<Float32Array> {
  const raw = await new AudioContext().decodeAudioData(await file.arrayBuffer());
  const off = new OfflineAudioContext(1, Math.ceil(raw.duration * RATE), RATE);
  const src = off.createBufferSource();
  src.buffer = raw;
  src.connect(off.destination);
  src.start();
  return (await off.startRendering()).getChannelData(0);
}

/** Peaks for drawing a waveform: `bins` values between 0 and 1. */
export function peaks(pcm: Float32Array, bins: number): number[] {
  const out: number[] = [];
  const per = Math.max(1, Math.floor(pcm.length / bins));
  for (let b = 0; b < bins; b++) {
    let m = 0;
    for (let i = b * per; i < Math.min(pcm.length, (b + 1) * per); i++) m = Math.max(m, Math.abs(pcm[i]));
    out.push(Math.min(1, m));
  }
  return out;
}

let ctx: AudioContext | null = null;
let playing: AudioBufferSourceNode | null = null;

/** Unlock audio while a click still counts as permission to play. */
export function audioReady() {
  ctx ??= new AudioContext();
  void ctx.resume();
}

/** Play a sample vesperd made (`checked` with `preview`): base64 i16 LE PCM at `rate`. */
export function playPcm({ rate, pcm }: { rate: number; pcm: string }) {
  audioReady();
  playing?.stop();
  const bytes = Uint8Array.from(atob(pcm), (ch) => ch.charCodeAt(0));
  const samples = new Int16Array(bytes.buffer, 0, bytes.length >> 1);
  const buffer = ctx!.createBuffer(1, samples.length, rate);
  buffer.getChannelData(0).set(Float32Array.from(samples, (v) => v / 32768));
  playing = ctx!.createBufferSource();
  playing.buffer = buffer;
  playing.connect(ctx!.destination);
  playing.start();
}

export function stopPcm() {
  playing?.stop();
  playing = null;
}
