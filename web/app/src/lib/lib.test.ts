import { describe, expect, it, vi } from 'vitest';
import { httpBase, initialAddress, wsUrl } from './backbone';
import { Connection } from './connection';
import { ago, change, clock, ms, percent, signed, usd } from './format';
import { format, parse } from './router';

const loc = (href: string) => new URL(href) as unknown as Location;
const doc = (portal = false) => ({ documentElement: { dataset: portal ? { portal: '1' } : {} } }) as unknown as Document;

describe('backbone', () => {
  it('dials the page host behind the portal or when vesperd serves the app', () => {
    expect(initialAddress(loc('https://v.example.com/'), doc(true), false)).toBe('v.example.com');
    expect(initialAddress(loc('http://10.0.0.5:7878/'), doc(), false)).toBe('10.0.0.5:7878');
  });
  it('takes ?backbone= first and falls back to :7878 from disk', () => {
    expect(initialAddress(loc('http://localhost:5173/?backbone=box:9000'), doc(), true)).toBe('box:9000');
    expect(initialAddress(loc('file:///tmp/index.html'), doc(), false)).toBe('127.0.0.1:7878');
  });
  it('builds ws and http URLs', () => {
    expect(wsUrl('h:1', loc('https://x/'))).toBe('wss://h:1');
    expect(wsUrl('ws://a:2', loc('https://x/'))).toBe('ws://a:2');
    expect(httpBase('x.example', loc('https://x.example/'))).toBe('');
    expect(httpBase('h:7878', loc('http://localhost:5173/'))).toBe('http://h:7878');
  });
});

describe('router', () => {
  it('reads pages and parts, and the classic addresses', () => {
    expect(parse('#history/abc')).toEqual({ page: 'history', parts: ['abc'] });
    expect(parse('#voices')).toEqual({ page: 'settings', parts: ['voices'] });
    expect(parse('#nowhere')).toEqual({ page: 'live', parts: [] });
    expect(format({ page: 'settings', parts: ['models', 'llm'] })).toBe('#settings/models/llm');
  });
});

describe('format', () => {
  it('speaks numbers plainly', () => {
    expect(clock(75)).toBe('1:15');
    expect(clock(3725)).toBe('1:02:05');
    expect(ms(840)).toBe('840 ms');
    expect(ms(2300)).toBe('2.3 s');
    expect(percent(0.456)).toBe('46%');
    expect(usd(0.0123)).toBe('$0.012');
    expect(signed(-0.3)).toBe('−0.30');
    expect(change(12, 10)).toBeCloseTo(0.2);
    expect(change(5, 0)).toBeNull();
    expect(ago(Date.now() - 5 * 60_000)).toBe('5 min ago');
  });
});

class FakeSocket {
  static OPEN = 1;
  static last: FakeSocket | null = null;
  readyState = 1;
  sent: any[] = [];
  binaryType = '';
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onmessage: ((m: { data: any }) => void) | null = null;
  constructor(public url: string) {
    FakeSocket.last = this;
  }
  send(d: any) {
    this.sent.push(typeof d === 'string' ? JSON.parse(d) : d);
  }
  close() {}
  receive(frame: any) {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
}

describe('connection', () => {
  it('follows calls, events, topics and answers ops by reply id', async () => {
    vi.stubGlobal('WebSocket', FakeSocket as any);
    const c = new Connection('h:1');
    c.connect();
    const ws = FakeSocket.last!;
    ws.onopen?.();
    ws.receive({ kind: 'hello', control: true, webrtc: true });
    expect(c.state.control).toBe(true);
    expect(c.state.webrtc).toBe(true);
    const seen: number[] = [];
    c.onEvent((e) => seen.push(e.seq));
    ws.receive({ kind: 'call_started', audio: { input_rate: 16000, output_rate: 24000 } });
    ws.receive({ kind: 'event', seq: 1, t_ms: 5, event: { type: 'user_transcript', data: 'hi' } });
    ws.receive({ kind: 'event', seq: 2, t_ms: 9, event: { type: 'barge_in' } });
    expect(c.state.call.own?.output_rate).toBe(24000);
    expect(c.events.map((e) => e.seq)).toEqual([1, 2]);
    expect(seen).toEqual([1, 2]);
    ws.receive({ kind: 'topic', topic: 'jobs', data: { by_status: { queued: 2 } } });
    expect(c.state.topics.jobs.by_status.queued).toBe(2);
    const answer = c.rpc('insight.note.add', { note: 'Be brief' });
    const sent = ws.sent.at(-1);
    expect(sent.op).toBe('insight.note.add');
    ws.receive({ kind: 'ack', op: 'queued' });
    ws.receive({ kind: 'reply', id: sent.id, op: 'insight.note.add', ok: true, data: { id: 'd_1' } });
    await expect(answer).resolves.toEqual({ id: 'd_1' });
    const failing = c.rpc('phone.dial', { to: '+1' });
    ws.receive({ kind: 'reply', id: ws.sent.at(-1).id, op: 'phone.dial', ok: false, error: 'no phone' });
    await expect(failing).rejects.toThrow('no phone');
    ws.receive({ kind: 'error', message: 'boom' });
    expect(c.state.notices.at(-1)?.text).toBe('boom');
    ws.receive({ kind: 'call_ended' });
    expect(c.state.call.active).toBe(false);
    c.close();
    vi.unstubAllGlobals();
  });

  it('lists every live call, follows a new one when following none, and watches on request', () => {
    vi.stubGlobal('WebSocket', FakeSocket as any);
    const c = new Connection('h:1');
    c.connect();
    const ws = FakeSocket.last!;
    ws.onopen?.();
    ws.receive({ kind: 'hello', control: true });
    ws.receive({ kind: 'calls', calls: [{ id: 'p1', agent: 'Sales', own: false, watching: false }] });
    expect(c.state.calls.map((x) => x.id)).toEqual(['p1']);
    expect(ws.sent.at(-1)).toEqual({ op: 'watch', call: 'p1' });
    ws.receive({ kind: 'call_started', audio: null, id: 'p1', agent: 'Sales' });
    expect([c.state.call.id, c.state.call.agent, c.state.call.own]).toEqual(['p1', 'Sales', null]);
    // Already following one: a second call is listed, not followed.
    const before = ws.sent.length;
    ws.receive({ kind: 'calls', calls: [{ id: 'p1', agent: 'Sales', own: false, watching: true }, { id: 'p2', agent: 'Support', own: false, watching: false }] });
    expect(ws.sent.length).toBe(before);
    c.watch('p2');
    expect(ws.sent.at(-1)).toEqual({ op: 'watch', call: 'p2' });
    c.close();
    vi.unstubAllGlobals();
  });
});
