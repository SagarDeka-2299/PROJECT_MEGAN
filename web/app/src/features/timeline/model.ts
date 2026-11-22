// The pipeline profile of a call, module by module, built only from the
// session's events: live as they come, and a saved call's events replayed
// through the very same rules (on the call's clock: `t` is ms from its start).
//
// A row per module, top to bottom in the order a turn runs through them. Each
// row holds bars (a span while the module works: lighter while it waits on
// someone else, solid while it works itself) and marks (a moment: ● output,
// ◆ decision, │ flush, ■ end of output, ✕ interruption, ! fault, ○ filler).
// Every piece may point at the piece that caused it (`cause`), so hovering one
// can light up why it happened.

export type RowId = 'vad' | 'asr' | 'timer' | 'judge' | 'context' | 'state' | 'vector' | 'brain' | 'tts' | 'play' | 'filler' | 'agent' | 'fault';
export type Kind = '' | 'ok' | 'bad' | 'warn' | 'other';
export type Sym = 'output' | 'decision' | 'flush' | 'end' | 'interrupt' | 'fault' | 'phrase';

export interface RowDef {
  id: RowId;
  name: string;
  /** The CSS variable the row's bars are drawn in. */
  hue: string;
  about: string;
}

export const ROWS: RowDef[] = [
  { id: 'vad', name: 'Voice (VAD)', hue: '--voice-user', about: 'Voice activity: the caller’s voice, or (grey) a voice that is not theirs.' },
  { id: 'asr', name: 'ASR', hue: '--voice-user', about: 'Speech-to-text, from the caller’s voice to the final transcript: lighter while words stream in, solid while it finalises.' },
  { id: 'timer', name: 'Silence timer', hue: '--chart-8', about: 'Counts the caller’s silence after they stop; when it runs out the turn can end.' },
  { id: 'judge', name: 'Turn detector', hue: '--chart-6', about: 'System 1 decides whether the caller’s turn is over, and marks where it ended.' },
  { id: 'context', name: 'Context', hue: '--chart-5', about: 'Composes the prompt (the history and the caller’s words); summarises old turns in the background.' },
  { id: 'state', name: 'State', hue: '--chart-5', about: 'The conversation state: what system 1 noticed, variables set, moves between states, and how it ended.' },
  { id: 'vector', name: 'Answer cache', hue: '--chart-7', about: 'Answers an external agent prepared, looked up by meaning before the LLM is asked.' },
  { id: 'brain', name: 'LLM', hue: '--chart-1', about: 'The reply: lighter while waiting for the first token, solid while writing.' },
  { id: 'tts', name: 'TTS', hue: '--chart-4', about: 'The voice, from the first words in to the end of its audio; │ = a part flushed to be spoken.' },
  { id: 'play', name: 'Playback', hue: '--voice-agent', about: 'VESPER on the caller’s speaker.' },
  { id: 'filler', name: 'Fillers', hue: '--chart-3', about: 'VESPER’s fillers (○ “Mm-hmm” while the caller is not done), and the caller’s sounds over VESPER.' },
  { id: 'agent', name: 'Back brain', hue: '--chart-2', about: 'The external agent’s inserts and interrupts.' },
  { id: 'fault', name: 'Faults', hue: '--error', about: 'Warnings and errors.' },
];

export const ROW_INDEX: Record<RowId, number> = Object.fromEntries(ROWS.map((r, i) => [r.id, i])) as Record<RowId, number>;

export interface Span {
  row: RowId;
  a: number;
  /** null: still open. */
  b: number | null;
  /** The last moment it was seen at work. */
  last: number;
  label: string;
  kind: Kind;
  cause?: Piece | null;
  /** Lighter before this (waiting), solid after (working). */
  solidAt?: number;
  /** A background job: drawn thinner. */
  tone?: 'bg';
  /** Kept open by a stream of events: a gap longer than this ends it. */
  gap?: number;
  seen?: number;
  /** How much later than its audio the VAD decided. */
  lag?: number;
  top?: number;
  parts?: number;
  left?: number;
}

export interface Mark {
  row: RowId;
  t: number;
  label: string;
  kind: Kind;
  sym: Sym;
  cause?: Piece | null;
  /** A turn's end: drawn as a faint line through every row. */
  guide?: boolean;
}

export type Piece = Span | Mark;
export const isMark = (p: Piece): p is Mark => 't' in p;

const quote = (t: string, n = 40) => `“${t.length > n ? t.slice(0, n) + '…' : t}”`;
export const fmtMs = (v: number) => `${Math.round(v).toLocaleString('en-US')} ms`;
/** ASR: a bar from the caller's voice to its last output; a gap this long with nothing new ends it there. */
const HEAR_GAP = 4000;

type Refs = Partial<Record<'voice' | 'transcript' | 'timerOut' | 'judging' | 'judged' | 'turnEnd' | 'prompt' | 'first' | 'filler' | 'llm' | 'tts', Piece | null>>;

/** The timeline being built: feed it events in order with `apply(t, type, data)`. */
export class TimelineModel {
  spans: Span[] = [];
  marks: Mark[] = [];
  open: Record<string, Span> = {};
  ref: Refs = {};
  /** The time of the event being applied (the call's clock, ms). */
  now = 0;
  /** The end of the call (saved calls), for drawing. */
  end = 0;
  private micAt: number | null = null;
  private full = 0;
  private ranOut: number | null = null;

  private spanOpen(row: RowId, label: string, kind: Kind = '', key = '', extra: Partial<Span> = {}): Span {
    this.spanClose(row, null, null, key);
    const s: Span = { row, a: this.now, b: null, last: this.now, label, kind, ...extra };
    this.open[`${row}|${key}`] = s;
    this.spans.push(s);
    return s;
  }

  private spanClose(row: RowId, label: string | null, kind: Kind | null, key = '', at = this.now): Span | null {
    const k = `${row}|${key}`;
    const s = this.open[k];
    if (!s) return null;
    s.b = Math.max(s.a, at);
    if (label) s.label = label;
    if (kind !== null) s.kind = kind;
    delete this.open[k];
    return s;
  }

  /** A span kept open by a stream of events (at `at`); a gap of more than `gap` ms, or another label, ends it. */
  private touch(row: RowId, label: string, gap = 300, kind: Kind = '', at = this.now, key = ''): Span {
    const k = `${row}|${key}`;
    const o = this.open[k];
    if (o && (o.label !== label || at - o.last > gap)) {
      o.b = o.last;
      delete this.open[k];
    }
    let s = this.open[k];
    if (!s) {
      s = { row, a: at, b: null, last: at, label, kind };
      this.open[k] = s;
      this.spans.push(s);
    }
    s.last = at;
    s.seen = this.now;
    s.gap = gap;
    s.kind = kind;
    return s;
  }

  /** A finished span; one that continues the row's last (same label, no gap) extends it. */
  private addSpan(row: RowId, a: number, b: number, label: string, kind: Kind = '', extra: Partial<Span> = {}): Span {
    const last = this.spans.findLast((x) => x.row === row);
    if (last && last.b !== null && last.label === label && last.kind === kind && a - last.b <= 5) {
      last.b = Math.max(last.b, b);
      return last;
    }
    const s: Span = { row, a, b, last: b, label, kind, ...extra };
    this.spans.push(s);
    return s;
  }

  private mark(row: RowId, label: string, kind: Kind = '', extra: Partial<Mark> = {}): Mark {
    const m: Mark = { row, t: this.now, label, kind, sym: 'output', ...extra };
    this.marks.push(m);
    return m;
  }

  private hearing(): Span {
    let s = this.open['asr|'];
    if (!s) {
      s = this.spanOpen('asr', 'hearing the caller', '', '', { cause: this.ref.voice });
      s.gap = HEAR_GAP;
    }
    s.last = s.seen = this.now;
    return s;
  }

  private replyOver(label: string, kind: Kind) {
    for (const row of ['brain', 'tts'] as RowId[]) this.spanClose(row, label, kind);
  }

  /** Fold one event (at `t` ms into the call) into the timeline. */
  apply(t: number, type: string, data: any = null) {
    this.now = t;
    const R = this.ref;
    switch (type) {
      case 'mic_started':
        this.micAt = t;
        break;
      // Where the audio is (the mic's start + its audio time), not when the VAD decided.
      case 'vad_frame': {
        const at = this.micAt !== null && data?.audio_ms != null ? this.micAt + data.audio_ms : t;
        if (data?.is_speech) {
          R.voice = this.touch('vad', 'the caller’s voice', 200, '', at, 'you');
          const asr = this.open['asr|'];
          if (asr) asr.last = asr.seen = t; // the ASR listens while they speak
        } else if (data?.other) this.touch('vad', 'a voice that is not the caller’s', 200, 'other', at, 'other');
        break;
      }
      case 'vad_segment': {
        const s = this.addSpan('vad', t, data.end, data.other ? 'a voice that is not the caller’s' : 'the caller’s voice', data.other ? 'other' : '', { lag: data.lag });
        if (!data.other) R.voice = s;
        break;
      }
      // ── ASR: one bar per utterance; ● where the transcript came ──
      case 'user_hearing':
        if (data) this.hearing().label = `words so far: ${quote(String(data))}`;
        break;
      case 'asr_busy':
        if (data) {
          const s = this.hearing();
          s.solidAt = s.solidAt ?? t;
          s.label = 'finalising the transcript';
        }
        break;
      case 'transcript_empty':
        this.spanClose('asr', 'heard no words', '');
        break;
      case 'user_transcript': {
        const s = this.open['asr|'] || this.hearing();
        this.spanClose('asr', `heard ${quote(String(data))}`, 'ok');
        R.transcript = this.mark('asr', `transcript: ${quote(String(data))}`, 'ok', { cause: s.cause || R.voice });
        break;
      }
      // ── Silence timer: counts only while the caller is quiet ──
      case 'silence_countdown': {
        const r = data.remaining_ms as number;
        const k = 'timer|';
        this.full = Math.max(this.full, r);
        const counting = r < this.full - 1;
        const o = this.open[k];
        if (o && (!counting || r > (o.left ?? Infinity) || t - (o.seen ?? o.last) > 250)) {
          o.b = o.last;
          o.label = 'silence timer: the caller spoke again';
          delete this.open[k];
        }
        if (!counting) {
          this.ranOut = null;
          break;
        }
        if (this.ranOut !== null && r <= this.ranOut) break; // the rest of a run that already ran out
        this.ranOut = null;
        let s = this.open[k];
        if (!s) {
          s = { row: 'timer', a: t - (this.full - r), b: null, last: t, label: 'silence timer counting', kind: '', cause: R.voice };
          this.open[k] = s;
          this.spans.push(s);
        }
        s.left = r;
        s.last = s.seen = t;
        s.gap = 250;
        if (r <= 60) {
          s.b = t + r;
          s.label = 'silence timer ran out';
          s.kind = 'warn';
          delete this.open[k];
          this.ranOut = r;
          R.timerOut = this.mark('timer', 'silence timer ran out: the turn ends once the words are in', 'warn', { sym: 'decision', t: s.b, cause: s });
        }
        break;
      }
      // ── Turn detector ──
      case 'turn_judging': {
        const c = [R.timerOut, R.transcript].filter((x): x is Piece => !!x).sort((p, q) => pieceTime(q) - pieceTime(p))[0];
        R.judging = this.spanOpen('judge', 'asking: is the turn over?', '', '', { cause: c });
        break;
      }
      case 'turn_judged': {
        const label = data.complete ? 'the turn is over' : data.garbled ? 'unclear: asked the caller to repeat' : `not over yet${data.filler ? `: VESPER says ${quote(data.filler, 20)}` : ''}`;
        const kind: Kind = data.complete ? 'ok' : data.garbled ? 'bad' : '';
        const s = this.spanClose('judge', label, kind);
        R.judged = data.complete ? s || R.judged : this.mark('judge', `turn detector: ${label}`, kind, { sym: 'decision', cause: s || R.transcript });
        break;
      }
      case 'turn_judge_failed': {
        const s = this.spanClose('judge', 'turn detector failed or timed out', 'bad');
        this.mark('judge', `turn detector failed: ${data}`, 'bad', { sym: 'fault', cause: s || R.transcript });
        break;
      }
      case 'gate_fired': {
        const s = this.spanClose('timer', null, null);
        if (s && data.path === 'slow') {
          s.label = 'silence timer ran out';
          s.kind = 'warn';
        }
        const fast = data.path === 'fast';
        const unfinished = data.path === 'unfinished';
        const why = unfinished ? R.filler || R.judged : fast ? R.judged : R.timerOut || s;
        R.first = R.tts = null; // a new reply follows
        R.turnEnd = this.mark('judge', unfinished ? 'the caller went quiet mid-thought: the LLM asks them to go on' : fast ? 'the turn ended: the turn detector decided' : 'the turn ended: the silence timer ran out', fast ? 'ok' : 'warn', { sym: 'decision', guide: true, cause: why });
        R.prompt = this.mark('context', 'prompt composed: the history and the caller’s words', '', { cause: R.turnEnd });
        break;
      }
      case 'phrase_said':
        R.first = R.filler = this.mark('filler', `VESPER said ${quote(data.text, 24)}: the caller was not done`, '', { sym: 'phrase', cause: R.judged });
        break;
      case 'state_inspected':
        if (data.mentioned?.length || data.off_topic || data.held?.length)
          this.mark('state', `system 1: ${[data.mentioned?.length ? `mentioned ${data.mentioned.join(', ')}` : '', data.off_topic ? 'off topic' : '', ...(data.held || [])].filter(Boolean).join('; ')}`, '', { sym: 'decision', cause: R.transcript });
        break;
      case 'state_variable_set':
        this.mark('state', `${data.name} = ${quote(String(data.value), 24)}`, 'ok');
        break;
      case 'state_work':
        this.mark('state', `work on ${data.name}: ${data.reused ? 'inputs unchanged, kept' : data.ok ? `${data.ms} ms` : 'failed'}`, data.ok ? 'ok' : 'bad');
        break;
      case 'state_variable_refused':
        this.mark('state', `${data.name} ${data.status}${data.required ? ' (required)' : ''}`, data.required ? 'bad' : '', { sym: 'decision' });
        break;
      case 'state_variable_cleared':
        this.mark('state', `${data.name} cleared: ${data.reason}`, '');
        break;
      case 'state_corrected':
        this.mark('state', `${data.name}: ${quote(String(data.old), 16)} → ${quote(String(data.new), 16)}${data.back_to ? `: back to ${data.back_to}` : ''}`, data.back_to ? 'warn' : '', { sym: 'decision' });
        break;
      case 'state_read_back':
        this.mark('state', `read back: ${quote(String(data.text), 48)}`, '');
        break;
      case 'state_confirmed':
        this.mark('state', `confirmed in ${data.state}`, 'ok', { sym: 'decision' });
        break;
      case 'state_changed':
        this.mark('state', `${data.from} → ${data.to}: ${data.reason}`, data.to === 'on_failure' ? 'bad' : 'ok', { sym: 'decision' });
        break;
      case 'conversation_ended':
        this.mark('state', data.success ? 'the goal was reached' : `failed: ${data.reason}`, data.success ? 'ok' : 'bad', { sym: 'end' });
        break;
      case 'compaction_started':
        this.spanOpen('context', `summarising ${data.turns} turns (in the background)`, '', 'compact', { tone: 'bg' });
        break;
      case 'compaction_done':
        this.spanClose('context', data.ok ? `folded ${data.turns} turns into the summary` : 'summary failed', data.ok ? 'ok' : 'bad', 'compact');
        break;
      case 'cache_lookup': {
        if (data.route === 'as_is') this.spanClose('brain', 'not asked: a prepared answer was used', '');
        const words: Record<string, string> = { as_is: 'a prepared answer, used as it is', as_context: 'a prepared answer, given to the LLM as context', miss: 'no prepared answer close enough' };
        this.mark('vector', `answer cache: ${words[data.route] ?? data.route} (${Number(data.score).toFixed(2)})`, data.route === 'miss' ? 'bad' : 'ok', { sym: 'decision', cause: R.turnEnd });
        break;
      }
      // ── LLM: lighter until the first token, solid while it writes ──
      case 'state':
        if (data === 'hearing_user') this.hearing();
        if (data === 'thinking') R.llm = this.spanOpen('brain', 'waiting for the first token', '', '', { cause: R.turnEnd });
        if ((data === 'speaking' || data === 'listening') && this.open['brain|'] && this.open['brain|'].solidAt === undefined) this.spanClose('brain', 'no LLM: said as written', '');
        if (data === 'listening') {
          if (!this.open['brain|']) this.spanClose('tts', 'reply over', null);
          const asr = this.open['asr|'];
          if (asr) asr.last = asr.seen = t;
        }
        break;
      case 'llm_streaming':
        if (data) {
          const s = this.open['brain|'] || (R.llm = this.spanOpen('brain', 'writing the reply', '', '', { cause: R.turnEnd }));
          s.solidAt = t;
          s.label = 'writing the reply';
          R.first = this.mark('brain', `first token, ${fmtMs(t - s.a)} after the request`, 'ok', { cause: s });
        } else {
          const s = this.spanClose('brain', 'reply written', 'ok');
          if (s) this.mark('brain', 'reply written', 'ok', { sym: 'end', cause: R.first || s });
        }
        break;
      // ── TTS: one bar per reply; │ per flush ──
      case 'tts_text_started':
        if (!this.open['tts|']) R.tts = this.spanOpen('tts', 'voicing the reply: words go in as the LLM writes them', '', '', { cause: R.first || R.llm, top: 0, parts: 0 });
        break;
      case 'tts_active': {
        const s = this.open['tts|'] || (R.tts = this.spanOpen('tts', 'voicing the reply', '', '', { cause: R.first || R.llm, top: 0, parts: 0 }));
        s.top = Math.max(s.top ?? 0, data.sentence_idx);
        s.parts = (s.parts ?? 0) + 1;
        this.mark('tts', `part ${data.sentence_idx} flushed (${data.chars} characters): speak it now`, '', { sym: 'flush', cause: this.open['brain|'] || R.first || s });
        break;
      }
      case 'tts_synthesized': {
        const s = this.open['tts|'];
        if (!s) break;
        s.last = t;
        if (data.sentence_idx >= (s.top ?? 0) && !this.open['brain|']) {
          this.spanClose('tts', `voiced the reply (${s.parts} part${s.parts === 1 ? '' : 's'}${data.cached ? ', from the phrase cache' : ''})`, 'ok');
          this.mark('tts', 'the voice finished the reply', 'ok', { sym: 'end', cause: s });
        }
        break;
      }
      case 'playback_queued': {
        const s = this.touch('play', 'VESPER on the speaker', 250);
        s.cause = s.cause || R.tts;
        break;
      }
      case 'playback_segment':
        this.addSpan('play', t, data.end, 'VESPER on the speaker', '', { cause: R.tts });
        break;
      case 'barge_in':
        this.mark('play', 'barge-in: the caller cut VESPER off', 'warn', { sym: 'interrupt', cause: R.voice });
        this.replyOver('cut off by the barge-in', 'warn');
        this.spanClose('filler', 'words: barge-in', 'bad', 'held');
        break;
      // ── The caller's sounds over VESPER ──
      case 'filler_heard':
        this.mark('filler', `the caller’s ${quote(data.text, 20)} matched a filler (${Number(data.score).toFixed(2)}): VESPER kept talking`, 'ok', { sym: 'decision', cause: R.voice });
        break;
      case 'playback_held':
        this.spanOpen('filler', 'playback held: is the sound words?', '', 'held', { cause: R.voice });
        break;
      case 'playback_resumed':
        this.spanClose('filler', 'no words: VESPER resumed', 'ok', 'held');
        break;
      case 'aside': {
        const s = this.spanClose('filler', 'words: VESPER went on', 'ok', 'held');
        this.mark('filler', `the caller said ${quote(data.said, 24)}: VESPER went on`, 'ok', { sym: 'decision', cause: s || R.voice });
        break;
      }
      // ── Back brain ──
      case 'insert_queued':
        this.mark('agent', `the agent queued ${data.kind === 'event' ? 'an event' : 'a ' + data.kind}`);
        break;
      case 'insert_started':
        if (data.kind !== 'event') this.spanClose('brain', 'no LLM: said as written', '');
        this.spanOpen('agent', data.kind === 'event' ? `event ${quote(data.text, 24)}` : `inserted ${data.kind}`);
        break;
      case 'insert_delivered': {
        const s = this.spanClose('agent', null, 'ok');
        this.mark('agent', 'delivered', 'ok', { sym: 'end', cause: s });
        break;
      }
      case 'insert_dropped': {
        const s = this.spanClose('agent', null, 'bad');
        this.mark('agent', 'cut off', 'bad', { sym: 'interrupt', cause: s });
        break;
      }
      case 'agent_interrupt':
        this.mark('agent', 'the agent interrupted VESPER', 'warn', { sym: 'interrupt' });
        break;
      case 'cache_updated':
        this.mark('agent', `answer cache now holds ${data.entries}`);
        break;
      // ── Faults (the STT hearing nothing is the ASR's own) ──
      case 'warn':
        if (/^STT heard nothing/.test(String(data))) {
          const s = this.spanClose('asr', String(data), 'bad');
          this.mark('asr', String(data), 'bad', { sym: 'fault', cause: s || R.voice });
        } else this.mark('fault', String(data), 'warn', { sym: 'fault' });
        break;
      case 'error':
      case 'fatal':
        this.mark('fault', String(data), 'bad', { sym: 'fault' });
        break;
      case 'provider_failover':
        this.mark('fault', `${data.slot} failed over: ${data.reason}`, 'warn', { sym: 'fault' });
        break;
      case 'stage_restarted':
        this.mark('fault', `stage ${data.stage} restarted`, 'warn', { sym: 'fault' });
        break;
      case 'events_shed':
        this.mark('fault', `${data.count} events dropped`, 'warn', { sym: 'fault' });
        break;
    }
  }

  /** Live: close what a stream stopped feeding, and forget what scrolled far out of view. */
  expire(now: number, keepFrom: number) {
    for (const [k, s] of Object.entries(this.open)) {
      if (s.gap && now - (s.seen ?? s.last) > s.gap) {
        s.b = s.last;
        delete this.open[k];
      }
    }
    if (this.spans.length > 400) this.spans = this.spans.filter((s) => s.b === null || s.b > keepFrom);
    if (this.marks.length > 400) this.marks = this.marks.filter((m) => m.t > keepFrom);
  }
}

/** When a piece happened (a mark's moment, a span's start). */
export function pieceTime(p: Piece): number {
  return isMark(p) ? p.t : p.a;
}

/** A saved call's timeline from its events (`/api/calls/<id>/timeline`), ending at `endMs`. */
export function buildPast(events: { t: number; type: string; data: any }[], endMs: number): TimelineModel {
  const m = new TimelineModel();
  for (const e of events) m.apply(e.t, e.type, e.data);
  for (const s of Object.values(m.open)) s.b = s.gap ? s.last : Math.max(s.last, endMs);
  m.open = {};
  m.end = Math.max(endMs, 1000, ...m.spans.map((s) => s.b ?? 0), ...m.marks.map((x) => x.t));
  return m;
}

/** How long after its cause a piece came: its moment (or start) against the cause's end if that came first, else when the cause got to work. */
export function causeDelay(self: Piece, cause: Piece): number {
  const at = isMark(self) ? self.t : self.a;
  const ct = isMark(cause) ? cause.t : cause.b !== null && cause.b <= at ? cause.b : (cause.solidAt ?? cause.a);
  return Math.max(0, at - ct);
}

// ── The time axis ────────────────────────────────────────────────────────

/** A tick step (ms) leaving at least `minPx` between ticks across `w` px for `span` ms. */
export function tickMs(span: number, w: number, minPx = 64): number {
  const steps = [10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 15000, 30000, 60000, 120000, 300000, 600000];
  return steps.find((s) => (w * s) / span >= minPx) ?? 1_200_000;
}

export function tickLabel(ms: number, step: number): string {
  if (ms >= 60000 && step >= 1000) return `${Math.floor(ms / 60000)}:${String(Math.floor((ms % 60000) / 1000)).padStart(2, '0')}`;
  return `${(ms / 1000).toFixed(step < 100 ? 2 : step < 1000 ? 1 : 0)} s`;
}

/** The live window both the voices and the pipeline show: a bar per 40 ms, up to 240 bars. */
export const SLOT_MS = 40;
export const liveWindowMs = (w: number) => Math.max(40, Math.min(240, Math.floor(w / 4))) * SLOT_MS;

// ── Zoom (saved calls) ───────────────────────────────────────────────────

export interface ZoomState {
  /** 1× = the whole call. */
  z: number;
  /** The window's start (ms). */
  from: number;
}

/** Zoom to `z` keeping the moment under `atFrac` (0..1 of the width) where it is. */
export function zoomTo(state: ZoomState, z: number, end: number, atFrac = 0.5): ZoomState {
  const span = end / state.z;
  const tc = state.from + atFrac * span;
  const nz = Math.max(1, Math.min(200, z));
  return clampZoom({ z: nz, from: tc - atFrac * (end / nz) }, end);
}

export function clampZoom(state: ZoomState, end: number): ZoomState {
  const span = end / state.z;
  return { z: state.z, from: Math.max(0, Math.min(state.from, Math.max(0, end - span))) };
}

/** While playing zoomed in, keep the playhead in view (jump so it sits 10% in). */
export function follow(state: ZoomState, play: number, end: number): ZoomState {
  const span = end / state.z;
  if (state.z > 1 && (play < state.from || play > state.from + span)) return clampZoom({ z: state.z, from: play - span * 0.1 }, end);
  return state;
}
