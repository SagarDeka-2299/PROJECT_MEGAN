import { connection } from '../../lib/connection';
import { liveStore } from './liveStore';

const event = (seq: number, t_ms: number, type: string, data: any = null) => connection.handle({ kind: 'event', seq, t_ms, event: { type, data } });

describe('liveStore', () => {
  it('folds the live call’s events into the conversation, the timeline and the state', () => {
    liveStore.init();
    connection.handle({ kind: 'call_started', audio: null });
    event(1, 0, 'state', 'hearing_user');
    event(2, 800, 'user_transcript', 'Book a table');
    event(3, 820, 'turn_judged', { complete: false, filler: 'Mm-hmm.' });
    event(4, 830, 'phrase_said', { text: 'Mm-hmm.' });
    event(5, 1500, 'user_transcript', 'for four');
    event(6, 1800, 'state', 'speaking');
    event(7, 1810, 'assistant_sentence', 'Done.');
    event(8, 2000, 'filler_heard', { text: 'great', score: 0.9 });
    event(9, 2100, 'state_variable_set', { name: 'party', value: '4' });
    event(10, 2200, 'vad_frame', { is_speech: true, rms: 0.12, audio_ms: 2200 });
    const lines = liveStore.lines([{ text: 'Great', audio: '/voice/fillers/7.wav' }]);
    expect(lines.map((l) => `${l.who}:${l.text}${l.phrase ? `(${l.phrase})` : ''}${l.heard ? '(heard)' : ''}`)).toEqual(['user:Book a table', 'vesper:Mm-hmm.(backchannel)', 'user:for four', 'vesper:Done.', 'user:great(heard)']);
    expect(lines[4].heard?.audio).toBe('/voice/fillers/7.wav');
    expect(liveStore.stateEvents).toHaveLength(1);
    expect(liveStore.timeline.marks.some((m) => m.row === 'filler' && m.sym === 'phrase')).toBe(true);
    expect(liveStore.level.you).toBeCloseTo(0.12);
    expect(liveStore.callNow()).toBeGreaterThanOrEqual(2200);
  });

  it('keeps the latency of each answered turn from the snapshots', () => {
    connection.handle({ kind: 'snapshot', snapshot: { t_ms: 3000, latency: { response: 900, asr: 100 } } });
    connection.handle({ kind: 'snapshot', snapshot: { t_ms: 3100, latency: { response: 900, asr: 100 } } });
    connection.handle({ kind: 'snapshot', snapshot: { t_ms: 9000, latency: { response: 1200 } } });
    expect(liveStore.turns.map((l) => l.response)).toEqual([900, 1200]);
  });

  it('starts over with the next call (or a reconnect’s replay)', () => {
    connection.handle({ kind: 'call_started', audio: null });
    expect(liveStore.lines(null)).toEqual([]);
    expect(liveStore.turns).toEqual([]);
    event(1, 0, 'user_transcript', 'Hello again');
    expect(liveStore.lines(null).map((l) => l.text)).toEqual(['Hello again']);
  });
});
