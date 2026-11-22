import { buildPast, causeDelay, clampZoom, follow, isMark, liveWindowMs, tickLabel, tickMs, TimelineModel, zoomTo, type Span } from './model';

const ev = (t: number, type: string, data: any = null) => ({ t, type, data });

describe('TimelineModel', () => {
  it('builds a turn: voice, ASR, judge, LLM, TTS, playback, each caused by the one before', () => {
    const m = buildPast(
      [
        ev(0, 'mic_started'),
        ev(100, 'vad_segment', { end: 900, lag: 40, other: false }),
        ev(150, 'state', 'hearing_user'),
        ev(300, 'user_hearing', 'hel'),
        ev(950, 'asr_busy', true),
        ev(1000, 'user_transcript', 'hello'),
        ev(1010, 'turn_judging'),
        ev(1200, 'turn_judged', { complete: true }),
        ev(1210, 'gate_fired', { path: 'fast' }),
        ev(1220, 'state', 'thinking'),
        ev(1500, 'llm_streaming', true),
        ev(1550, 'tts_text_started', { sentence_idx: 1 }),
        ev(1700, 'tts_active', { sentence_idx: 1, chars: 12 }),
        ev(1800, 'llm_streaming', false),
        ev(1900, 'tts_synthesized', { sentence_idx: 1, samples: 100, cached: false }),
        ev(2000, 'playback_segment', { end: 3000 }),
        ev(3100, 'state', 'listening'),
      ],
      3200,
    );
    const span = (row: string) => m.spans.find((s) => s.row === row)!;
    expect(span('vad')).toMatchObject({ a: 100, b: 900, lag: 40 });
    expect(span('asr')).toMatchObject({ a: 150, b: 1000, kind: 'ok', solidAt: 950 });
    expect(span('asr').label).toContain('hello');
    const transcript = m.marks.find((x) => x.row === 'asr')!;
    expect(transcript.cause).toBe(span('vad'));
    expect(span('judge')).toMatchObject({ a: 1010, b: 1200, kind: 'ok' });
    const turnEnd = m.marks.find((x) => x.guide)!;
    expect(turnEnd).toMatchObject({ t: 1210, row: 'judge', kind: 'ok' });
    expect(turnEnd.cause).toBe(span('judge'));
    expect(span('brain')).toMatchObject({ a: 1220, b: 1800, solidAt: 1500, kind: 'ok' });
    expect(span('brain').cause).toBe(turnEnd);
    expect(span('tts')).toMatchObject({ a: 1550, b: 1900, kind: 'ok', parts: 1 });
    expect(span('play')).toMatchObject({ a: 2000, b: 3000 });
    expect(m.end).toBe(3200);
    expect(causeDelay(span('brain'), turnEnd)).toBe(10);
  });

  it('times the silence timer from when the pause began, and marks it running out', () => {
    const m = new TimelineModel();
    m.apply(0, 'silence_countdown', { remaining_ms: 800 }); // full length while speaking
    // Counting down from 400 ms in (reported every 50 ms).
    for (let t = 500; t <= 1150; t += 50) m.apply(t, 'silence_countdown', { remaining_ms: 800 - (t - 400) });
    const s = m.spans.find((x) => x.row === 'timer')!;
    expect(s.a).toBe(400);
    expect(s.b).toBe(1200);
    expect(s.kind).toBe('warn');
    expect(m.marks.find((x) => x.row === 'timer')).toMatchObject({ sym: 'decision', t: 1200 });
  });

  it('marks fillers both ways, barge-ins and faults', () => {
    const m = new TimelineModel();
    m.apply(0, 'turn_judged', { complete: false, filler: 'Mm-hmm.' });
    m.apply(10, 'phrase_said', { text: 'Mm-hmm.' });
    m.apply(20, 'playback_held');
    m.apply(400, 'playback_resumed');
    m.apply(500, 'filler_heard', { text: 'yeah', score: 0.9 });
    m.apply(600, 'barge_in');
    m.apply(700, 'warn', 'STT heard nothing');
    m.apply(800, 'error', 'boom');
    expect(m.marks.map((x) => `${x.row}:${x.sym}`)).toEqual(['judge:decision', 'filler:phrase', 'filler:decision', 'play:interrupt', 'asr:fault', 'fault:fault']);
    expect(m.spans.find((x) => x.row === 'filler')).toMatchObject({ a: 20, b: 400, kind: 'ok' });
  });

  it('places live VAD frames where their audio is, and ends a stream after its gap', () => {
    const m = new TimelineModel();
    m.apply(1000, 'mic_started');
    m.apply(1500, 'vad_frame', { is_speech: true, rms: 0.1, audio_ms: 100 });
    m.apply(1520, 'vad_frame', { is_speech: true, rms: 0.1, audio_ms: 120 });
    const s = m.spans[0];
    expect(s).toMatchObject({ row: 'vad', a: 1100, last: 1120, b: null });
    m.expire(2000, 0);
    expect(s.b).toBe(1120);
  });

  it('closes what is still open at the end of a saved call', () => {
    const m = buildPast([ev(0, 'state', 'thinking')], 5000);
    expect(m.spans[0]).toMatchObject({ row: 'brain', b: 5000 });
    expect(Object.keys(m.open)).toHaveLength(0);
    expect(isMark(m.spans[0] as Span)).toBe(false);
  });
});

describe('axis and zoom', () => {
  it('picks round tick steps at least 64 px apart', () => {
    expect(tickMs(10_000, 640)).toBe(1000);
    expect(tickMs(60_000, 640)).toBe(10_000);
    expect(tickLabel(1500, 500)).toBe('1.5 s');
    expect(tickLabel(125_000, 5000)).toBe('2:05');
  });
  it('zooms around a point and clamps to the call', () => {
    let z = zoomTo({ z: 1, from: 0 }, 4, 60_000, 0.5);
    expect(z).toEqual({ z: 4, from: 22_500 });
    z = clampZoom({ z: 4, from: 59_000 }, 60_000);
    expect(z.from).toBe(45_000);
    expect(zoomTo({ z: 1, from: 0 }, 0.2, 60_000).z).toBe(1);
    expect(follow({ z: 4, from: 0 }, 30_000, 60_000).from).toBe(28_500);
    expect(follow({ z: 4, from: 25_000 }, 30_000, 60_000).from).toBe(25_000);
  });
  it('shows up to 9.6 s live', () => {
    expect(liveWindowMs(2000)).toBe(9600);
    expect(liveWindowMs(400)).toBe(4000);
  });
});
