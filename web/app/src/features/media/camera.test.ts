import { vi } from 'vitest';
import { connection } from '../../lib/connection';
import { Camera, flowUsesCamera } from './camera';

const flush = () => new Promise((r) => setTimeout(r, 0));

describe('Camera', () => {
  let sent: any[];
  let track: { stop: ReturnType<typeof vi.fn> };
  beforeEach(() => {
    sent = [];
    track = { stop: vi.fn() };
    Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: { getUserMedia: vi.fn(() => Promise.resolve({ getTracks: () => [track] })) } });
    vi.spyOn(connection, 'send').mockImplementation((cmd: any) => {
      sent.push(cmd);
      return true;
    });
    vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue(undefined);
    vi.spyOn(connection, 'notify').mockImplementation(() => {});
    connection.state = { ...connection.state, status: 'connected', call: { active: true, own: { input_rate: 16000, output_rate: 24000 }, since: 0 } };
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('sends a picture a second during its own call and stops when the call ends', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const cam = new Camera(() => 'SlBFRw==');
    await cam.open();
    vi.advanceTimersByTime(3000);
    expect(sent).toEqual(Array(3).fill({ op: 'camera_frame', jpeg_base64: 'SlBFRw==' }));
    connection.handle({ kind: 'call_ended' });
    expect(cam.state).toEqual({ stage: 'off', stream: null });
    expect(track.stop).toHaveBeenCalled();
    vi.advanceTimersByTime(5000);
    expect(sent).toHaveLength(3);
  });

  it('stops when the call is gone without a frame (a dropped connection)', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const cam = new Camera(() => 'x');
    await cam.open();
    vi.advanceTimersByTime(1000);
    connection.state = { ...connection.state, status: 'reconnecting', call: { active: false, own: null, since: null } };
    vi.advanceTimersByTime(1000);
    expect(cam.state.stage).toBe('off');
    expect(sent).toHaveLength(1);
  });

  it('sends nothing for a call this browser only watches', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    connection.state = { ...connection.state, call: { active: true, own: null, since: 0 } };
    const cam = new Camera(() => 'x');
    await cam.open();
    vi.advanceTimersByTime(3000);
    expect(sent).toEqual([]);
    cam.close();
  });

  it('says so and stays off when the camera is refused', async () => {
    (navigator.mediaDevices.getUserMedia as any).mockImplementation(() => Promise.reject(new Error('Permission denied')));
    const cam = new Camera();
    await cam.open();
    await flush();
    expect(cam.state.stage).toBe('off');
    expect(connection.notify).toHaveBeenCalledWith(expect.stringContaining('Permission denied'), 'error');
  });

  it('knows which flows look at the camera', () => {
    expect(flowUsesCamera({ states: [{ state: 'Camera: @camera_now' }] })).toBe(true);
    expect(flowUsesCamera({ states: [{ state: '@mic_turn' }] })).toBe(false);
    expect(flowUsesCamera(null)).toBe(false);
  });
});
