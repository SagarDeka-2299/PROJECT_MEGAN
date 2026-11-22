// The conversation as lines, folded from the session's events by the same
// rules vesperd uses to save a call (crates/vesper-link/src/history.rs,
// CallRecord::apply), so a live call and the same call in History read the
// same. On top of the saved lines it keeps what only a live view has (the
// words heard so far, the reply's tokens) and what the saved record leaves
// out but belongs in the conversation: the caller's sounds over VESPER that
// matched one of their fillers (`filler_heard`), the kind of each of VESPER's
// phrases (backchannel, nudge, repair) and answers taken from the cache.

export type Who = 'user' | 'vesper' | 'agent';
export type PhraseKind = 'backchannel' | 'nudge' | 'repair';

export interface CacheTag {
  route: 'as_is' | 'as_context';
  score: number;
}

export interface Line {
  id: number;
  who: Who;
  text: string;
  /** VESPER's phrase from system 1 (a filler, a nudge, a repair): a line of its own. */
  phrase?: PhraseKind;
  /** Said over a reply that went on. */
  aside?: boolean;
  /** An aside whose place in the reply is not exactly known: shown after it. */
  floating?: boolean;
  /** The caller barged in on this reply (only its start was heard). */
  interrupted?: boolean;
  /** The reply came from the answer cache. */
  cached?: CacheTag;
  /** When it was heard, ms from the call's start (and its recording's). */
  fromMs?: number;
  toMs?: number;
  /** The caller's sound over VESPER that matched one of their fillers (`filler_heard`). */
  heard?: { score: number; audio?: string | null };
}

/** A recognised filler of the caller's (`filler_heard`), `t` ms into the call. */
export interface HeardFiller {
  t: number;
  text: string;
  score: number;
}

/** What the turn judge said last (for naming VESPER's phrases). */
export interface Judged {
  complete?: boolean;
  garbled?: boolean;
  filler?: string | null;
}

const norm = (s: string) => s.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
const words = (s: string) => s.split(/\s+/).filter(Boolean);

/** A phrase of VESPER's, named from the turn judge's last ruling: unclear words get a repair, a turn not yet over a backchannel, anything else is a nudge. */
export function phraseKind(judged: Judged | null | undefined, text: string): PhraseKind {
  if (judged?.garbled) return 'repair';
  if (judged && !judged.complete && judged.filler) return norm(judged.filler) === norm(text) || !text ? 'backchannel' : 'nudge';
  return 'nudge';
}

/** The live call's conversation, fed its events in order. */
export class ConversationFold {
  lines: Line[] = [];
  heardFillers: HeardFiller[] = [];
  /** The words heard so far while the caller speaks (streaming STT). */
  hearing = '';
  /** The reply's tokens since its last sentence. */
  tokens = '';
  phase = 'listening';
  /** Bumped when anything the transcript shows changed. */
  version = 0;
  private nextId = 1;
  private hearingFrom: number | null = null;
  private judged: Judged | null = null;
  private pendingCache: CacheTag | null = null;

  /** The id the next line will get (a streaming line shown before it exists uses it, so nothing remounts). */
  get upcomingId() {
    return this.nextId;
  }

  private push(line: Omit<Line, 'id'>): Line {
    const l = { id: this.nextId++, ...line };
    this.lines.push(l);
    return l;
  }

  /** The reply being delivered: the last line that is not a floating aside, if it is VESPER's (a phrase is a line of its own, never a reply). */
  reply(): Line | null {
    const l = this.lines.findLast((x) => !x.floating);
    return l && l.who === 'vesper' && !l.phrase ? l : null;
  }

  /** Fold one event (`t` ms into the call). Returns whether the transcript changed. */
  apply(t: number, type: string, data: any = null): boolean {
    switch (type) {
      case 'state': {
        this.phase = String(data);
        if (data === 'hearing_user') this.hearingFrom ??= t;
        if (data === 'speaking') {
          this.hearingFrom = null; // a sound that was no line of its own
          const r = this.reply();
          if (r && r.fromMs === undefined) r.fromMs = t;
        }
        if (data === 'listening') {
          const r = this.reply();
          if (r && r.fromMs !== undefined && r.toMs === undefined) r.toMs = t;
        }
        if (data === 'listening' || data === 'hearing_user') this.tokens = '';
        break;
      }
      case 'user_hearing':
        this.hearing = data ? String(data) : '';
        break;
      case 'user_transcript':
        this.hearing = '';
        this.pushUserSegment(String(data ?? ''), t);
        break;
      case 'assistant_token':
        this.tokens += String(data ?? '');
        break;
      case 'assistant_sentence': {
        this.tokens = '';
        this.pushAssistantSentence(String(data ?? ''));
        // Started over audio already playing: no Speaking event will time it.
        if (this.phase !== 'thinking') {
          const r = this.reply();
          if (r && r.fromMs === undefined) r.fromMs = t;
        }
        break;
      }
      case 'barge_in': {
        const r = this.reply();
        if (r && r.fromMs !== undefined && r.toMs === undefined) r.toMs = t;
        if (r) r.interrupted = true;
        this.tokens = '';
        break;
      }
      case 'aside':
        this.hearingFrom = null;
        this.aside(String(data?.said ?? ''), data?.heard ?? null, Math.max(0, t - (data?.ago_ms ?? 0)));
        break;
      case 'insert_started': {
        this.tokens = '';
        const kind = data?.kind;
        this.push({ who: 'agent', text: kind === 'event' ? `event · ${data?.text ?? ''}` : kind === 'speech' ? 'inserted speech' : 'inserted sound' });
        break;
      }
      case 'agent_interrupt':
        this.push({ who: 'agent', text: 'interrupt' });
        break;
      case 'phrase_said': {
        this.tokens = '';
        const text = String(data?.text ?? '');
        this.push({ who: 'vesper', text, phrase: phraseKind(this.judged, text), fromMs: t, toMs: t });
        break;
      }
      case 'filler_heard':
        this.heardFillers.push({ t, text: String(data?.text ?? ''), score: Number(data?.score ?? 0) });
        break;
      case 'turn_judged':
        this.judged = data ?? null;
        return false;
      case 'cache_lookup':
        this.pendingCache = data && data.route !== 'miss' ? { route: data.route, score: Number(data.score) } : null;
        return false;
      default:
        return false;
    }
    this.version++;
    return true;
  }

  /** One transcribed speech segment: segments of one turn (split at pauses) read as one line. */
  private pushUserSegment(text: string, t: number) {
    const from = this.hearingFrom ?? t;
    this.hearingFrom = null;
    const last = this.lines[this.lines.length - 1];
    if (last && last.who === 'user' && !last.aside) {
      last.text += ' ' + text.trim();
      last.toMs = t;
    } else this.push({ who: 'user', text: text.trim(), fromMs: from, toMs: t });
  }

  /** One sentence of the reply: appended to the reply in progress, or a new line. */
  private pushAssistantSentence(sentence: string) {
    const s = sentence.trim();
    if (!s) return;
    const r = this.reply();
    if (r) r.text = r.text ? `${r.text} ${s}` : s;
    else {
      const cached = this.pendingCache ?? undefined;
      this.pendingCache = null;
      this.push({ who: 'vesper', text: s, ...(cached ? { cached } : {}) });
    }
  }

  /** The caller said `said` over the reply, which went on: the reply splits after the words heard by then (`heard`), or (not exactly known) the aside floats after the reply. */
  private aside(said: string, heard: string | null, t: number) {
    const entry: Omit<Line, 'id'> = { who: 'user', text: said, aside: true, fromMs: t, toMs: t };
    if (heard === null || heard === undefined) {
      this.push({ ...entry, floating: true });
      return;
    }
    const at = this.lines.length;
    // `heard` counts from the reply's start: its earlier pieces (split off by earlier asides) are behind the last one.
    let start = 0;
    for (let i = this.lines.length - 1; i >= 0; i--) {
      if (this.lines[i].who === 'user' && !this.lines[i].aside) {
        start = i + 1;
        break;
      }
    }
    const before = this.lines.slice(start, Math.max(0, at - 1)).filter((e) => e.who === 'vesper').reduce((n, e) => n + words(e.text).length, 0);
    const n = Math.max(0, words(heard).length - before);
    const last = this.lines[at - 1];
    if (last && last.who === 'vesper') {
      const w = words(last.text);
      if (n === 0) {
        // Before any of this piece was heard: the aside comes first.
        this.lines.splice(at - 1, 0, { id: this.nextId++, ...entry });
        return;
      }
      if (n <= w.length) {
        const rest = w.slice(n).join(' ');
        last.text = w.slice(0, n).join(' ');
        const wasTo = last.toMs;
        last.toMs = last.fromMs !== undefined ? t : undefined;
        this.push(entry);
        if (rest) this.push({ who: 'vesper', text: rest, fromMs: t, ...(wasTo !== undefined ? { toMs: wasTo } : {}) });
        return;
      }
    }
    this.push(entry);
  }
}

/** Fold a whole list of events (e.g. a call's so far). */
export function foldEvents(events: { t: number; type: string; data: any }[]): ConversationFold {
  const f = new ConversationFold();
  for (const e of events) f.apply(e.t, e.type, e.data);
  return f;
}

// ── Saved calls ───────────────────────────────────────────────────────────

/** A saved transcript line (`record.transcript[]` from /api/calls/<id>). */
export interface SavedEntry {
  at?: string;
  speaker: 'user' | 'assistant' | 'agent' | string;
  text: string;
  interrupted?: boolean;
  aside?: boolean;
  floating?: boolean;
  filler?: boolean;
  from_ms?: number | null;
  to_ms?: number | null;
}

/**
 * A saved call's lines: its transcript, with what its events add (the
 * phrases' kinds, cached answers). `events` are the timeline's (`{t, type, data}`),
 * optional: older calls have none.
 */
export function linesFromRecord(transcript: SavedEntry[], events: { t: number; type: string; data: any }[] = []): Line[] {
  const lines: Line[] = transcript.map((e, i) => {
    const who: Who = e.speaker === 'user' ? 'user' : e.speaker === 'assistant' ? 'vesper' : 'agent';
    const l: Line = { id: i + 1, who, text: e.text };
    if (e.aside) l.aside = true;
    if (e.floating) l.floating = true;
    if (e.interrupted) l.interrupted = true;
    if (e.from_ms !== null && e.from_ms !== undefined) l.fromMs = e.from_ms;
    if (e.to_ms !== null && e.to_ms !== undefined) l.toMs = e.to_ms;
    if (e.filler) l.phrase = 'nudge';
    return l;
  });
  // The phrases, in order, against the phrase_said events (each named by the ruling before it).
  let judged: Judged | null = null;
  const kinds: PhraseKind[] = [];
  const lookups: { t: number; tag: CacheTag | null }[] = [];
  for (const e of events) {
    if (e.type === 'turn_judged') judged = e.data;
    else if (e.type === 'phrase_said') kinds.push(phraseKind(judged, String(e.data?.text ?? '')));
    else if (e.type === 'cache_lookup') lookups.push({ t: e.t, tag: e.data && e.data.route !== 'miss' ? { route: e.data.route, score: Number(e.data.score) } : null });
  }
  let k = 0;
  for (const l of lines) if (l.phrase && k < kinds.length) l.phrase = kinds[k++];
  // A cached answer: the first reply (not a phrase) after the lookup.
  for (const { t, tag } of lookups) {
    if (!tag) continue;
    const r = lines.find((l) => l.who === 'vesper' && !l.phrase && l.fromMs !== undefined && l.fromMs >= t);
    if (r && !r.cached) r.cached = tag;
  }
  return lines;
}

/** The caller's recognised fillers from a saved call's events. */
export function heardFromEvents(events: { t: number; type: string; data: any }[]): HeardFiller[] {
  return events.filter((e) => e.type === 'filler_heard').map((e) => ({ t: e.t, text: String(e.data?.text ?? ''), score: Number(e.data?.score ?? 0) }));
}

/**
 * The conversation as shown: the lines, with each recognised filler of the
 * caller's placed inline after the last line heard by its time (the reply it
 * was said over). The same rule for live and saved calls.
 */
export function mergeHeard(lines: Line[], heard: HeardFiller[], audioFor?: (text: string) => string | null | undefined, firstId = 1_000_000): Line[] {
  if (!heard.length) return lines;
  // Each line's time: its own, or the one before it (agent lines have none).
  const times: number[] = [];
  let prev = -Infinity;
  for (const l of lines) {
    prev = l.fromMs ?? prev;
    times.push(prev);
  }
  const out: Line[] = [];
  const sorted = [...heard].sort((a, b) => a.t - b.t);
  let j = 0;
  const filler = (h: HeardFiller, n: number): Line => ({ id: firstId + n, who: 'user', text: h.text, aside: true, fromMs: h.t, toMs: h.t, heard: { score: h.score, audio: audioFor?.(h.text) ?? null } });
  let n = 0;
  for (let i = 0; i < lines.length; i++) {
    // Fillers said before this line was heard go in front of it (but never before the first line).
    while (j < sorted.length && i > 0 && sorted[j].t < times[i]) out.push(filler(sorted[j++], n++));
    out.push(lines[i]);
  }
  while (j < sorted.length) out.push(filler(sorted[j++], n++));
  return out;
}

/** Find a filler's recording in the voice's fillers (`voice.fillers`: `{text, audio}`). */
export function fillerAudio(fillers: { text?: string; audio?: string | null }[] | null | undefined, text: string): string | null {
  if (!fillers?.length) return null;
  const k = norm(text);
  return fillers.find((f) => f.audio && norm(f.text ?? '') === k)?.audio ?? null;
}

/** "3 from the caller · 4 replies". */
export function countLine(lines: Line[]): string {
  const u = lines.filter((l) => l.who === 'user' && !l.heard).length;
  const r = lines.filter((l) => l.who === 'vesper' && !l.phrase).length;
  return `${u} from the caller · ${r} ${r === 1 ? 'reply' : 'replies'}`;
}
