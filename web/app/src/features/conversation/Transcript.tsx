import { ChatCircleDots, Robot, SpeakerHigh } from '@phosphor-icons/react';
import { memo, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { cn, EmptyState } from '../../components/ui';
import { clock } from '../../lib/format';
import { playClip } from '../audio/clip';
import { url } from '../../lib/api';
import { reducedMotion } from '../timeline/theme';
import type { Line } from './fold';

export interface LiveExtras {
  /** Words heard so far while the caller speaks. */
  hearing: string;
  /** The reply's tokens since its last sentence. */
  tokens: string;
  /** VESPER is speaking (a caret blinks on the reply). */
  speaking: boolean;
  /** The id the next line will get (streaming lines use it as their key). */
  upcomingId: number;
}

export interface TranscriptProps {
  lines: Line[];
  /** Live: what streams in before it is a line. */
  live?: LiveExtras;
  /** The line heard at the playhead (saved calls). */
  activeId?: number | null;
  /** Saved calls: jump the recording to a line. */
  onSeek?: (ms: number) => void;
  /** Keep the newest line in view while the reader is at the bottom (live). */
  follow?: boolean;
  /** Announce finished lines to screen readers (live). */
  announce?: boolean;
  /** Scroll the active line into view (while playing). */
  trackActive?: boolean;
  empty?: { title: string; text: string };
  className?: string;
}

const PHRASE_CHIP: Record<string, { label: string; title: string }> = {
  backchannel: { label: 'backchannel', title: 'A filler from system 1 while the caller was not done' },
  nudge: { label: 'nudge', title: 'Invites the caller to go on' },
  repair: { label: 'repair', title: 'The words were unclear: VESPER asked the caller to repeat' },
};

function Chip({ children, tone = 'neutral', title }: { children: ReactNode; tone?: 'neutral' | 'user' | 'agent' | 'warn' | 'success'; title?: string }) {
  const tones = {
    neutral: 'bg-surface-2 text-muted',
    user: 'bg-[color-mix(in_srgb,var(--voice-user)_13%,var(--surface))] text-voice-user',
    agent: 'bg-[color-mix(in_srgb,var(--voice-agent)_13%,var(--surface))] text-voice-agent',
    warn: 'bg-[color-mix(in_srgb,var(--warn)_15%,var(--surface))] text-warn',
    success: 'bg-[color-mix(in_srgb,var(--success)_13%,var(--surface))] text-success',
  };
  return (
    <span title={title} className={cn('inline-flex h-[18px] shrink-0 items-center whitespace-nowrap rounded-full px-1.5 text-[10.5px] font-medium leading-none', tones[tone])}>
      {children}
    </span>
  );
}

/**
 * One conversation, in order: the caller's lines (teal, left), VESPER's
 * (violet, right), and inline between them the short sounds each made over
 * the other — VESPER's backchannels, nudges and repairs, the caller's fillers
 * recognised over VESPER, asides — each marked by a chip. The agent's moves
 * are system lines. Live, the words heard and the reply's tokens stream in
 * place; a saved call highlights the line playing and seeks on click.
 */
export function Transcript({ lines, live, activeId, onSeek, follow, announce, trackActive, empty, className }: TranscriptProps) {
  const box = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const reply = lines.findLast((l) => !l.floating && !l.heard);
  const replyLine = reply && reply.who === 'vesper' && !reply.phrase ? reply : null;
  const lastLine = lines[lines.length - 1];
  const userOpen = lastLine && lastLine.who === 'user' && !lastLine.aside ? lastLine : null;

  // Follow the newest line, unless the reader scrolled up.
  useLayoutEffect(() => {
    const el = box.current;
    if (el && follow && atBottom.current) el.scrollTop = el.scrollHeight;
  });
  const onScroll = () => {
    const el = box.current;
    if (el) atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
  };
  useEffect(() => {
    if (!trackActive || activeId === null || activeId === undefined) return;
    box.current?.querySelector<HTMLElement>(`[data-line="${activeId}"]`)?.scrollIntoView?.({ block: 'nearest', behavior: reducedMotion() ? 'auto' : 'smooth' });
  }, [activeId, trackActive]);

  const streamingReply = live && live.tokens && !replyLine;
  const streamingUser = live && live.hearing && !userOpen;
  if (!lines.length && !streamingReply && !streamingUser) {
    return (
      <div className={cn('grid place-items-center', className)}>
        <EmptyState icon={<ChatCircleDots size={32} />} title={empty?.title ?? 'Nothing said yet'}>
          {empty?.text ?? 'The transcript streams here as the call goes.'}
        </EmptyState>
      </div>
    );
  }
  return (
    <div ref={box} onScroll={onScroll} className={cn('overflow-y-auto overscroll-contain', className)}>
      <ol className="flex flex-col gap-2 px-4 py-3" aria-label="Conversation">
        {lines.map((l) => (
          <LineView
            key={l.id}
            line={l}
            active={l.id === activeId}
            onSeek={onSeek}
            tokens={live && l === replyLine ? live.tokens : ''}
            caret={!!live && l === replyLine && (live.speaking || !!live.tokens)}
            hearing={live && l === userOpen ? live.hearing : ''}
          />
        ))}
        {streamingReply && <LineView key={`next-vesper-${live.upcomingId}`} line={{ id: -1, who: 'vesper', text: '' }} tokens={live.tokens} caret />}
        {streamingUser && <LineView key={`next-user-${live.upcomingId}`} line={{ id: -2, who: 'user', text: '' }} hearing={live.hearing} />}
      </ol>
      {announce && <Announcer lines={lines} />}
    </div>
  );
}

interface LineViewProps {
  line: Line;
  active?: boolean;
  onSeek?: (ms: number) => void;
  tokens?: string;
  caret?: boolean;
  hearing?: string;
}

const LineView = memo(function LineView({ line: l, active, onSeek, tokens = '', caret, hearing = '' }: LineViewProps) {
  const seekable = !!onSeek && l.fromMs !== undefined;
  const seek = () => seekable && onSeek!(l.fromMs!);
  const onKey = (e: KeyboardEvent) => {
    if (seekable && (e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      seek();
    }
  };
  const when = l.fromMs !== undefined ? clock(l.fromMs / 1000) : null;

  if (l.who === 'agent') {
    return (
      <li data-line={l.id} className="animate-in flex items-center justify-center gap-2 py-0.5 text-xs text-muted">
        <span className="h-px flex-1 bg-hairline" aria-hidden />
        <Robot size={14} aria-hidden />
        <span>
          <span className="font-medium text-ink-2">Agent</span> · {l.text}
        </span>
        <span className="h-px flex-1 bg-hairline" aria-hidden />
      </li>
    );
  }

  const user = l.who === 'user';
  // A short sound made over the other: a compact inline line on its speaker's side.
  if (l.phrase || l.heard) {
    return <MinorLine line={l} active={active} onSeek={onSeek} />;
  }
  return (
    <li data-line={l.id} className={cn('animate-in flex', user ? 'justify-start' : 'justify-end')}>
      <div
        role={seekable ? 'button' : undefined}
        tabIndex={seekable ? 0 : undefined}
        onClick={seekable ? seek : undefined}
        onKeyDown={seekable ? onKey : undefined}
        aria-label={seekable ? `${user ? 'Caller' : 'VESPER'} at ${when}: play from here` : undefined}
        aria-current={active ? 'true' : undefined}
        className={cn(
          'max-w-[88%] rounded-2xl border px-3 py-2 transition-[background,border-color] duration-150',
          user ? 'rounded-bl-md border-[color-mix(in_srgb,var(--voice-user)_22%,var(--hairline))] bg-[color-mix(in_srgb,var(--voice-user)_6%,var(--surface))]' : 'rounded-br-md border-[color-mix(in_srgb,var(--voice-agent)_22%,var(--hairline))] bg-[color-mix(in_srgb,var(--voice-agent)_6%,var(--surface))]',
          seekable && 'cursor-pointer hover:border-hairline-strong',
          active && (user ? 'border-voice-user bg-[color-mix(in_srgb,var(--voice-user)_14%,var(--surface))]' : 'border-voice-agent bg-[color-mix(in_srgb,var(--voice-agent)_14%,var(--surface))]'),
        )}
      >
        <div className={cn('mb-0.5 flex flex-wrap items-center gap-1.5 text-[11px]', user ? '' : 'justify-end')}>
          <span className={cn('font-semibold tracking-wide', user ? 'text-voice-user' : 'text-voice-agent')}>{user ? 'Caller' : 'VESPER'}</span>
          {when && <span className="font-mono text-muted tabular">{when}</span>}
          {l.aside && <Chip tone="user" title={l.floating ? 'Said while VESPER answered; where exactly is not known' : 'Said while VESPER answered, which went on'}>said over VESPER</Chip>}
          {l.cached && <Chip tone="success" title="Answered from the answer cache">{l.cached.route === 'as_is' ? `cached answer ${l.cached.score.toFixed(2)}` : `cache as context ${l.cached.score.toFixed(2)}`}</Chip>}
          {l.interrupted && <Chip tone="warn" title="The caller barged in: only the start was heard">cut off</Chip>}
        </div>
        <p className={cn('whitespace-pre-wrap break-words text-[14px] leading-relaxed text-ink', l.interrupted && 'text-body')}>
          {l.text}
          {tokens && (
            <>
              {l.text ? ' ' : ''}
              <span className="text-body">{tokens}</span>
            </>
          )}
          {hearing && (
            <>
              {l.text ? ' ' : ''}
              <span className="italic text-muted">{hearing}</span>
            </>
          )}
          {caret && <span className="caret text-voice-agent" aria-hidden />}
        </p>
      </div>
    </li>
  );
}, sameProps);

/** Lines are compared by value (a live fold mutates its lines; the view gets copies). */
function sameLine(a: Line, b: Line): boolean {
  if (a === b) return true;
  const ka = Object.keys(a) as (keyof Line)[];
  if (ka.length !== Object.keys(b).length) return false;
  return ka.every((k) => (k === 'cached' || k === 'heard' ? JSON.stringify(a[k]) === JSON.stringify(b[k]) : a[k] === b[k]));
}

function sameProps(a: LineViewProps, b: LineViewProps): boolean {
  return sameLine(a.line, b.line) && a.active === b.active && a.onSeek === b.onSeek && a.tokens === b.tokens && a.caret === b.caret && a.hearing === b.hearing;
}

function MinorLine({ line: l, active, onSeek }: { line: Line; active?: boolean; onSeek?: (ms: number) => void }) {
  const [playing, setPlaying] = useState(false);
  const user = l.who === 'user';
  const audio = l.heard?.audio ?? null;
  const when = l.fromMs !== undefined ? clock(l.fromMs / 1000) : null;
  const chip = l.phrase ? PHRASE_CHIP[l.phrase] : null;
  const action = audio
    ? () => {
        setPlaying(true);
        void playClip(url(audio), () => setPlaying(false));
      }
    : onSeek && l.fromMs !== undefined
      ? () => onSeek(l.fromMs!)
      : null;
  const label = `${user ? 'Caller' : 'VESPER'} ${l.heard ? 'filler' : chip?.label ?? 'phrase'} “${l.text}”${when ? ` at ${when}` : ''}`;
  const body = (
    <>
      <span className={cn('size-1.5 shrink-0 rounded-full', user ? 'bg-voice-user' : 'bg-voice-agent')} aria-hidden />
      <span className={cn('text-[11px] font-semibold', user ? 'text-voice-user' : 'text-voice-agent')}>{user ? 'Caller' : 'VESPER'}</span>
      <span className="truncate text-[13px] text-ink-2">“{l.text}”</span>
      {chip && (
        <Chip tone="agent" title={chip.title}>
          {chip.label}
        </Chip>
      )}
      {l.heard && (
        <>
          <Chip tone="user" title="Said over VESPER, and matched one of the caller’s fillers: VESPER kept talking">
            filler heard ({l.heard.score.toFixed(2)})
          </Chip>
        </>
      )}
      {when && <span className="font-mono text-[11px] text-muted tabular">{when}</span>}
      {audio && <SpeakerHigh size={13} className={cn('shrink-0', playing ? 'text-voice-user' : 'text-muted')} aria-hidden />}
    </>
  );
  const cls = cn(
    'inline-flex min-w-0 max-w-[88%] flex-wrap items-center gap-1.5 rounded-2xl border border-dashed px-2.5 py-1 text-left transition-colors duration-150',
    user ? 'border-[color-mix(in_srgb,var(--voice-user)_35%,var(--hairline))]' : 'border-[color-mix(in_srgb,var(--voice-agent)_35%,var(--hairline))]',
    action && 'hover:bg-surface-2',
    active && 'bg-surface-2 border-solid',
  );
  return (
    <li data-line={l.id} className={cn('animate-in flex', user ? 'justify-start pl-3' : 'justify-end pr-3')}>
      {action ? (
        <button type="button" onClick={action} className={cls} aria-label={audio ? `${label}: hear it` : `${label}: play from here`} title={audio ? 'Click to hear it' : 'Play from here'}>
          {body}
        </button>
      ) : (
        <span className={cls} aria-label={label}>
          {body}
        </span>
      )}
    </li>
  );
}

/** Says each finished line once (the last one may still grow, so it waits). */
function Announcer({ lines }: { lines: Line[] }) {
  const said = useRef(new Set<number>());
  const first = useRef(true);
  const [text, setText] = useState('');
  useEffect(() => {
    // Lines already there when the view opened are not read out.
    if (first.current) {
      first.current = false;
      for (const l of lines.slice(0, -1)) said.current.add(l.id);
      return;
    }
    const done = lines.filter((l, i) => !said.current.has(l.id) && (i < lines.length - 1 || l.phrase || l.heard || l.who === 'agent'));
    if (!done.length) return;
    for (const l of done) said.current.add(l.id);
    setText(done.map((l) => `${l.who === 'user' ? 'Caller' : l.who === 'vesper' ? 'VESPER' : 'Agent'}: ${l.text}`).join('. '));
  }, [lines]);
  return (
    <div className="sr-only" aria-live="polite" aria-atomic="true">
      {text}
    </div>
  );
}
