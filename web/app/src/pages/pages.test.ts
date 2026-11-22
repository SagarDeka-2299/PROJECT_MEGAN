import type { Line } from '../features/conversation/fold';
import { lastAtOrBefore } from '../features/audio/usePlayhead';
import { matches, qualityTone, callTitle } from './history/callMeta';
import { lineAt } from './history/CallView';
import { callView } from './live/CallBar';
import { flowChoices } from './live/flows';

describe('History', () => {
  const lines: Line[] = [
    { id: 1, who: 'user', text: 'a', fromMs: 0, toMs: 1000 },
    { id: 2, who: 'vesper', text: 'm', phrase: 'backchannel', fromMs: 1100 },
    { id: 3, who: 'vesper', text: 'b', fromMs: 1500 },
    { id: 4, who: 'user', text: 'c', fromMs: 4000, toMs: 4100 },
  ];
  it('finds the line heard at the playhead', () => {
    expect(lineAt(lines, 0)).toBeNull();
    expect(lineAt(lines, 500)).toBe(1);
    expect(lineAt(lines, 1200)).toBeNull();
    expect(lineAt(lines, 3000)).toBe(3); // until the next line starts
    expect(lineAt(lines, 4200)).toBe(4); // at least 400 ms
    expect(lineAt(lines, 5000)).toBeNull();
  });
  it('binary-searches the events at the playhead', () => {
    const rows = [{ t: 0 }, { t: 100 }, { t: 100 }, { t: 900 }];
    expect(lastAtOrBefore(rows, 100, (r) => r.t)).toBe(2);
    expect(lastAtOrBefore(rows, -1, (r) => r.t)).toBe(-1);
    expect(lastAtOrBefore(rows, 5000, (r) => r.t)).toBe(3);
  });
  it('searches calls by what the list shows', () => {
    const c = { id: 'abc', started_at: '2026-11-03T14:05:00Z', ended_at: null, secs: 70, preview: 'Book a table for four', turns: 3, channel: 'phone', peer: '+4412345', summary: null, emotion: 'joy' };
    expect(matches(c, 'table four')).toBe(true);
    expect(matches(c, 'phone +4412')).toBe(true);
    expect(matches(c, 'joy')).toBe(true);
    expect(matches(c, 'pizza')).toBe(false);
    expect(callTitle(c)).toBe('Book a table for four');
    expect(qualityTone(80)).toBe('success');
    expect(qualityTone(40)).toBe('error');
  });
});

describe('Live', () => {
  it('names the call’s state', () => {
    expect(callView({ status: 'reconnecting', active: true, stage: 'live', hadCall: true })).toBe('offline');
    expect(callView({ status: 'connected', active: false, stage: 'mic', hadCall: false })).toBe('mic');
    expect(callView({ status: 'connected', active: false, stage: 'starting', hadCall: false })).toBe('connecting');
    expect(callView({ status: 'connected', active: true, stage: 'starting', hadCall: false })).toBe('connecting');
    expect(callView({ status: 'connected', active: true, stage: 'idle', hadCall: false })).toBe('live');
    expect(callView({ status: 'connected', active: false, stage: 'idle', hadCall: true })).toBe('ended');
    expect(callView({ status: 'connected', active: false, stage: 'idle', hadCall: false })).toBe('idle');
  });
  it('lists the example and the saved flows', () => {
    const c = flowChoices({ flow_example: { name: 'booking' }, flows: [{ name: 'support' }, { name: 'booking' }] });
    expect(c.map((x) => x.label)).toEqual(['booking (example)', 'support']);
    expect(flowChoices(null)).toEqual([]);
  });
});
