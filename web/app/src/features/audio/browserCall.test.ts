import { vi } from 'vitest';
import { connection } from '../../lib/connection';
import { BrowserCall } from './browserCall';

// Just enough of the browser for a call to start.
class FakeTrack {
  stop = vi.fn();
}
class FakeCtx {
  sampleRate = 48000;
  currentTime = 0;
  destination = {};
  resume = () => Promise.resolve();
  close = () => Promise.resolve();
  createGain = () => ({ gain: { value: 1, setValueAtTime() {}, linearRampToValueAtTime() {} }, connect() {}, disconnect() {} });
  createBuffer = (_c: number, n: number) => ({ getChannelData: () => new Float32Array(n), copyToChannel() {} });
  createBufferSource = () => ({ connect() {}, start() {}, stop() {}, buffer: null });
  createScriptProcessor = () => ({ connect() {}, disconnect() {}, onaudioprocess: null });
  createMediaStreamSource = () => ({ connect() {} });
}
let peers: FakePeer[] = [];
class FakePeer {
  connectionState = 'new';
  iceGatheringState = 'complete';
  localDescription: { sdp: string } | null = null;
  onconnectionstatechange: (() => void) | null = null;
  ontrack: unknown = null;
  remote: unknown = null;
  closed = false;
  constructor() {
    peers.push(this);
  }
  addTrack() {}
  addEventListener() {}
  createOffer = () => Promise.resolve({ type: 'offer', sdp: 'v=0 offer' });
  setLocalDescription = (d: { sdp: string }) => {
    this.localDescription = d;
    return Promise.resolve();
  };
  setRemoteDescription = (d: unknown) => {
    this.remote = d;
    return Promise.resolve();
  };
  close() {
    this.closed = true;
  }
  connect() {
    this.connectionState = 'connected';
    this.onconnectionstatechange?.();
  }
}

const tick = () => new Promise((r) => setTimeout(r, 0));

describe('BrowserCall', () => {
  let sent: any[];
  beforeEach(() => {
    peers = [];
    sent = [];
    vi.stubGlobal('AudioContext', FakeCtx);
    vi.stubGlobal('RTCPeerConnection', FakePeer);
    vi.stubGlobal('MediaStream', class {});
    Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: { getUserMedia: vi.fn(() => Promise.resolve({ getTracks: () => [new FakeTrack()], getAudioTracks: () => [new FakeTrack()] })) } });
    vi.spyOn(connection, 'send').mockImplementation((cmd: any) => {
      sent.push(cmd);
      return true;
    });
    vi.spyOn(connection, 'notify').mockImplementation(() => {});
    connection.state = { ...connection.state, status: 'connected', control: true, webrtc: true, call: { active: false, own: null, since: null } };
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('offers WebRTC, applies the answer, and goes live once the peer connects', async () => {
    const call = new BrowserCall();
    await call.start('booking', true);
    expect(sent).toEqual([{ op: 'start_call', flow: 'booking', webrtc: { sdp: 'v=0 offer' } }]);
    expect(call.state).toMatchObject({ stage: 'starting', transport: 'webrtc' });
    connection.handle({ kind: 'webrtc_answer', sdp: 'v=0 answer' });
    await tick();
    expect(peers[0].remote).toEqual({ type: 'answer', sdp: 'v=0 answer' });
    connection.handle({ kind: 'call_started', audio: { input_rate: 16000, output_rate: 24000 } });
    expect(call.state.stage).toBe('starting'); // no audio path yet
    peers[0].connect();
    expect(call.state.stage).toBe('live');
    connection.handle({ kind: 'call_ended' });
    expect(call.state.stage).toBe('idle');
    expect(peers[0].closed).toBe(true);
  });

  it('starts again over the WebSocket when vesperd refuses WebRTC, and says so once', async () => {
    const call = new BrowserCall();
    await call.start('', true);
    connection.handle({ kind: 'error', message: 'webrtc: not enabled on this server' });
    expect(sent[1]).toEqual({ op: 'start_call', flow: undefined });
    expect(call.state).toMatchObject({ stage: 'starting', transport: 'websocket', fellBack: true });
    expect(connection.notify).toHaveBeenCalledWith(expect.stringContaining('WebSocket'), 'info');
    // A late echo of the WebRTC attempt changes nothing.
    connection.handle({ kind: 'error', message: 'webrtc: the audio connection closed' });
    expect(call.state.stage).toBe('starting');
    connection.handle({ kind: 'call_started', audio: { input_rate: 16000, output_rate: 24000 } });
    expect(call.state.stage).toBe('live');
    call.end();
    expect(sent[sent.length - 1]).toEqual({ op: 'end_call' });
  });

  it('ends a WebRTC call that never connected and starts it over the WebSocket', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      const call = new BrowserCall();
      await call.start('', true);
      connection.handle({ kind: 'call_started', audio: { input_rate: 16000, output_rate: 24000 } });
      vi.advanceTimersByTime(8_000);
      expect(sent[1]).toEqual({ op: 'end_call' });
      connection.handle({ kind: 'call_ended' });
      expect(sent[2]).toEqual({ op: 'start_call', flow: undefined });
      expect(call.state).toMatchObject({ stage: 'starting', transport: 'websocket' });
    } finally {
      vi.useRealTimers();
    }
  });

  it('goes straight over the WebSocket when WebRTC is not offered or not wanted', async () => {
    connection.state = { ...connection.state, webrtc: false };
    const call = new BrowserCall();
    await call.start('', true);
    expect(sent).toEqual([{ op: 'start_call', flow: undefined }]);
    expect(peers).toHaveLength(0);
    connection.handle({ kind: 'error', message: 'a call is already running' });
    expect(call.state.stage).toBe('idle');
  });
});
