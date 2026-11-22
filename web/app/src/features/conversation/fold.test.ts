import { ConversationFold, countLine, fillerAudio, foldEvents, heardFromEvents, linesFromRecord, mergeHeard, phraseKind, type SavedEntry } from './fold';

type Ev = { t: number; type: string; data?: any };
const fold = (evs: Ev[]) => foldEvents(evs.map((e) => ({ data: null, ...e })));
const full = (evs: Ev[]) => evs.map((e) => ({ data: null, ...e }));
const brief = (lines: { who: string; text: string }[]) => lines.map((l) => `${l.who}: ${l.text}`);

describe('ConversationFold', () => {
  it('joins one turn’s segments and starts a new line after VESPER', () => {
    const f = fold([
      { t: 100, type: 'state', data: 'hearing_user' },
      { t: 900, type: 'user_transcript', data: 'I would like' },
      { t: 1500, type: 'user_transcript', data: 'a table' },
      { t: 2000, type: 'state', data: 'thinking' },
      { t: 2100, type: 'assistant_sentence', data: 'Sure.' },
      { t: 2200, type: 'state', data: 'speaking' },
      { t: 2300, type: 'assistant_sentence', data: 'For how many?' },
      { t: 3000, type: 'state', data: 'listening' },
      { t: 3500, type: 'user_transcript', data: 'Four.' },
    ]);
    expect(brief(f.lines)).toEqual(['user: I would like a table', 'vesper: Sure. For how many?', 'user: Four.']);
    expect(f.lines[0]).toMatchObject({ fromMs: 100, toMs: 1500 });
    expect(f.lines[1]).toMatchObject({ fromMs: 2200, toMs: 3000 });
  });

  it('puts VESPER’s phrases inline, each named by the ruling before it', () => {
    const f = fold([
      { t: 0, type: 'user_transcript', data: 'I was thinking' },
      { t: 10, type: 'turn_judged', data: { complete: false, filler: 'Mm-hmm.', garbled: false } },
      { t: 20, type: 'phrase_said', data: { text: 'Mm-hmm.' } },
      { t: 900, type: 'user_transcript', data: 'about Tuesday' },
      { t: 950, type: 'turn_judged', data: { complete: false, filler: null, garbled: true } },
      { t: 960, type: 'phrase_said', data: { text: 'Sorry, say that again?' } },
    ]);
    expect(brief(f.lines)).toEqual(['user: I was thinking', 'vesper: Mm-hmm.', 'user: about Tuesday', 'vesper: Sorry, say that again?']);
    expect(f.lines[1].phrase).toBe('backchannel');
    expect(f.lines[3].phrase).toBe('repair');
  });

  it('never appends a reply to a phrase', () => {
    const f = fold([
      { t: 0, type: 'phrase_said', data: { text: 'Go on.' } },
      { t: 10, type: 'assistant_sentence', data: 'Hello.' },
    ]);
    expect(brief(f.lines)).toEqual(['vesper: Go on.', 'vesper: Hello.']);
  });

  it('splits the reply where an aside was said, and keeps the rest going', () => {
    const f = fold([
      { t: 0, type: 'user_transcript', data: 'Hi' },
      { t: 100, type: 'state', data: 'speaking' },
      { t: 110, type: 'assistant_sentence', data: 'We open at nine and close at five.' },
      { t: 2000, type: 'aside', data: { said: 'nine?', heard: 'We open at nine', ago_ms: 200 } },
      { t: 2100, type: 'assistant_sentence', data: 'Every day.' },
    ]);
    expect(brief(f.lines)).toEqual(['user: Hi', 'vesper: We open at nine', 'user: nine?', 'vesper: and close at five. Every day.']);
    expect(f.lines[2]).toMatchObject({ aside: true, fromMs: 1800 });
    expect(f.lines[1].toMs).toBe(1800);
  });

  it('floats an aside whose place is unknown after the reply', () => {
    const f = fold([
      { t: 0, type: 'assistant_sentence', data: 'One.' },
      { t: 10, type: 'aside', data: { said: 'ok', heard: null, ago_ms: 0 } },
      { t: 20, type: 'assistant_sentence', data: 'Two.' },
    ]);
    expect(brief(f.lines)).toEqual(['vesper: One. Two.', 'user: ok']);
    expect(f.lines[1].floating).toBe(true);
  });

  it('marks a reply cut off by a barge-in and drops its tokens', () => {
    const f = new ConversationFold();
    f.apply(0, 'state', 'speaking');
    f.apply(1, 'assistant_sentence', 'Let me tell you');
    f.apply(2, 'assistant_token', ' about');
    expect(f.tokens).toBe(' about');
    f.apply(3, 'barge_in', null);
    expect(f.lines[0]).toMatchObject({ interrupted: true, toMs: 3 });
    expect(f.tokens).toBe('');
  });

  it('streams the words heard and tags a cached answer', () => {
    const f = new ConversationFold();
    f.apply(0, 'user_hearing', 'when do');
    expect(f.hearing).toBe('when do');
    f.apply(1, 'user_transcript', 'When do you open?');
    expect(f.hearing).toBe('');
    expect(f.apply(2, 'cache_lookup', { route: 'as_is', score: 0.93, question: 'opening' })).toBe(false);
    f.apply(3, 'assistant_sentence', 'At nine.');
    expect(f.lines[1].cached).toEqual({ route: 'as_is', score: 0.93 });
  });

  it('turns agent moves into system lines', () => {
    const f = fold([
      { t: 0, type: 'insert_started', data: { kind: 'event', text: 'Taxi here' } },
      { t: 1, type: 'agent_interrupt' },
    ]);
    expect(brief(f.lines)).toEqual(['agent: event · Taxi here', 'agent: interrupt']);
  });
});

describe('the caller’s fillers inline', () => {
  it('places a recognised filler after the reply it was said over', () => {
    const f = fold([
      { t: 0, type: 'user_transcript', data: 'Tell me' },
      { t: 500, type: 'state', data: 'speaking' },
      { t: 510, type: 'assistant_sentence', data: 'Sure, here goes.' },
      { t: 900, type: 'filler_heard', data: { text: 'yeah', score: 0.87 } },
      { t: 1000, type: 'assistant_sentence', data: 'More.' },
      { t: 2000, type: 'state', data: 'listening' },
      { t: 2500, type: 'user_transcript', data: 'Thanks' },
    ]);
    const shown = mergeHeard(f.lines, f.heardFillers, (t) => (t === 'yeah' ? '/voice/fillers/3.wav' : null));
    expect(brief(shown)).toEqual(['user: Tell me', 'vesper: Sure, here goes. More.', 'user: yeah', 'user: Thanks']);
    expect(shown[2].heard).toEqual({ score: 0.87, audio: '/voice/fillers/3.wav' });
    expect(countLine(shown)).toBe('2 from the caller · 1 reply');
  });

  it('finds a filler’s recording by its words', () => {
    expect(fillerAudio([{ text: 'Yeah, sure', audio: '/voice/fillers/1.wav' }], 'yeah sure')).toBe('/voice/fillers/1.wav');
    expect(fillerAudio([{ text: 'mm', audio: null }], 'mm')).toBeNull();
    expect(fillerAudio(null, 'x')).toBeNull();
  });
});

describe('saved calls read like live ones', () => {
  const events: Ev[] = [
    { t: 0, type: 'state', data: 'hearing_user' },
    { t: 800, type: 'user_transcript', data: 'Book a table' },
    { t: 820, type: 'turn_judged', data: { complete: false, filler: 'Mm-hmm.' } },
    { t: 830, type: 'phrase_said', data: { text: 'Mm-hmm.' } },
    { t: 1500, type: 'user_transcript', data: 'for four' },
    { t: 1600, type: 'cache_lookup', data: { route: 'as_context', score: 0.81 } },
    { t: 1700, type: 'state', data: 'thinking' },
    { t: 1800, type: 'state', data: 'speaking' },
    { t: 1810, type: 'assistant_sentence', data: 'Done.' }, // after Speaking with no reply yet: timed by the sentence
    { t: 2000, type: 'filler_heard', data: { text: 'great', score: 0.9 } },
    { t: 2500, type: 'state', data: 'listening' },
  ];
  // What vesperd saves for these events (history.rs).
  const saved: SavedEntry[] = [
    { speaker: 'user', text: 'Book a table', from_ms: 0, to_ms: 800 },
    { speaker: 'assistant', text: 'Mm-hmm.', filler: true, from_ms: 830, to_ms: 830 },
    { speaker: 'user', text: 'for four', from_ms: 1500, to_ms: 1500 },
    { speaker: 'assistant', text: 'Done.', from_ms: 1810, to_ms: 2500 },
  ];
  it('gives the same lines, chips and fillers', () => {
    const f = fold(events);
    const live = mergeHeard(f.lines, f.heardFillers);
    const past = mergeHeard(linesFromRecord(saved, full(events)), heardFromEvents(full(events)));
    const strip = (ls: typeof live) => ls.map(({ id: _id, ...rest }) => rest);
    expect(strip(past)).toEqual(strip(live));
    expect(past[1].phrase).toBe('backchannel');
    expect(past[3].cached).toEqual({ route: 'as_context', score: 0.81 });
    expect(past[4].heard?.score).toBe(0.9);
  });
  it('works without events (older calls)', () => {
    const lines = linesFromRecord(saved);
    expect(lines[1].phrase).toBe('nudge');
    expect(lines.map((l) => l.who)).toEqual(['user', 'vesper', 'user', 'vesper']);
  });
});

describe('phraseKind', () => {
  it('names repairs, backchannels and nudges', () => {
    expect(phraseKind({ garbled: true }, 'Sorry?')).toBe('repair');
    expect(phraseKind({ complete: false, filler: 'Go on.' }, 'Go on.')).toBe('backchannel');
    expect(phraseKind({ complete: false, filler: 'Go on.' }, 'And then?')).toBe('nudge');
    expect(phraseKind(null, 'Are you there?')).toBe('nudge');
  });
});
