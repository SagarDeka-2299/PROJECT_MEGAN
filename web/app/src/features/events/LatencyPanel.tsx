import { Timer } from '@phosphor-icons/react';
import { useState } from 'react';
import { cn, EmptyState } from '../../components/ui';
import { ms } from '../../lib/format';
import type { Latency } from '../../lib/protocol';

/** The parts of a response, in the order they happen. */
export const PARTS: { key: keyof Latency; label: string; hue: string; about: string }[] = [
  { key: 'turn_detect', label: 'Turn detect', hue: '--chart-6', about: 'From the caller stopping to the turn being over' },
  { key: 'asr', label: 'ASR', hue: '--voice-user', about: 'The transcript’s last words' },
  { key: 'llm_first_token', label: 'First token', hue: '--chart-1', about: 'The LLM’s first token' },
  { key: 'first_audio', label: 'First audio', hue: '--chart-4', about: 'The voice’s first audio' },
];

/** Each part as a share of the turn's bar (scaled to the longest response). */
export function segments(l: Latency, scale: number): { key: keyof Latency; pct: number; v: number }[] {
  const top = Math.max(1, scale);
  return PARTS.map((p) => ({ key: p.key, v: Number(l[p.key] ?? 0), pct: Math.max(0, (Number(l[p.key] ?? 0) / top) * 100) })).filter((s) => s.v > 0);
}

const MODULES: { key: string; name: string; hue: string; cells: (l: any) => [string, string][] }[] = [
  { key: 'stt', name: 'Transcription', hue: '--voice-user', cells: (l) => [['latency', ms(l.avg_ms)], ['per audio minute', l.audio_ms ? ms(l.busy_ms / (l.audio_ms / 60000)) : '–'], ['speed · real time', l.busy_ms && l.audio_ms ? `${(l.audio_ms / l.busy_ms).toFixed(1)}×` : '–']] },
  { key: 'judge', name: 'System 1', hue: '--chart-6', cells: (l) => [['average', ms(l.avg_ms)], ['p50', ms(l.p50_ms)], ['p95', ms(l.p95_ms)]] },
  { key: 'llm', name: 'LLM', hue: '--chart-1', cells: (l) => [['first token', ms(l.first_byte_ms)], ['p95 total', ms(l.p95_ms)], ['tokens/s', l.generating_ms && l.output_tokens ? String(Math.round(l.output_tokens / (l.generating_ms / 1000))) : '–']] },
  { key: 'tts', name: 'TTS', hue: '--chart-4', cells: (l) => [['first audio', ms(l.first_byte_ms)], ['p95 total', ms(l.p95_ms)], ['speed · real time', l.busy_ms && l.audio_ms ? `${(l.audio_ms / l.busy_ms).toFixed(1)}×` : '–']] },
];

/**
 * How fast VESPER answered: per turn, the response (the caller stopping →
 * VESPER's first sound) split into turn detect · ASR · first token · first
 * audio; and each provider's speed in this call.
 */
export function LatencyPanel({ turns, modules, className }: { turns: Latency[]; modules?: Record<string, any> | null; className?: string }) {
  const answered = turns.filter((l) => l.response !== null && l.response !== undefined);
  const [pick, setPick] = useState<number | null>(null);
  const sel = pick !== null && pick < answered.length ? pick : answered.length - 1;
  const cur = answered[sel];
  const scale = Math.max(1, ...answered.map((l) => Math.max(Number(l.response ?? 0), PARTS.reduce((s, p) => s + Number(l[p.key] ?? 0), 0))));
  const mods = MODULES.filter((m) => modules?.[m.key]);
  if (!answered.length && !mods.length)
    return (
      <div className={cn('grid place-items-center', className)}>
        <EmptyState icon={<Timer size={30} />} title="No turns timed yet">
          Each answered turn’s response time shows here.
        </EmptyState>
      </div>
    );
  const big = cur?.response ?? null;
  return (
    <div className={cn('overflow-y-auto px-4 py-3', className)}>
      {cur && (
        <>
          <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
            <span className="font-display text-4xl font-light tracking-tight text-ink tabular">{big === null ? '–' : big < 1000 ? big : (big / 1000).toFixed(2)}</span>
            <span className="text-sm text-muted">{big === null ? '' : big < 1000 ? 'ms' : 's'}</span>
            <span className="text-xs text-muted">
              turn {sel + 1} of {answered.length} · the caller stopping → first sound
            </span>
          </div>
          <div className="mt-3 grid gap-1.5">
            {PARTS.map((p) => {
              const v = cur[p.key];
              return (
                <div key={p.key} className="grid grid-cols-[88px_minmax(0,1fr)_64px] items-center gap-2 text-xs" title={p.about}>
                  <span className="text-muted">{p.label}</span>
                  <span className="h-2 overflow-hidden rounded-full bg-surface-2">
                    <span className="block h-full rounded-full transition-[width] duration-200" style={{ width: `${v ? Math.max(2, (Number(v) / scale) * 100) : 0}%`, background: `var(${p.hue})` }} />
                  </span>
                  <span className="text-right font-mono text-ink-2 tabular">{ms(v)}</span>
                </div>
              );
            })}
          </div>
          <h3 className="mb-1.5 mt-4 text-xs font-medium text-muted">Every turn · click one for its split</h3>
          <ol className="grid gap-1" aria-label="Response time per turn">
            {answered.map((l, i) => (
              <li key={i}>
                <button
                  type="button"
                  onClick={() => setPick(i)}
                  aria-pressed={i === sel}
                  aria-label={`Turn ${i + 1}: ${ms(l.response)}`}
                  className={cn('grid w-full grid-cols-[28px_minmax(0,1fr)_56px] items-center gap-2 rounded-md px-1 py-0.5 text-left text-[11px] transition-colors duration-150 hover:bg-surface-2', i === sel && 'bg-surface-2')}
                >
                  <span className="font-mono text-muted tabular">{i + 1}</span>
                  <span className="relative flex h-2.5 overflow-hidden rounded-full bg-surface-2">
                    {segments(l, scale).map((s) => (
                      <span key={s.key} className="h-full" style={{ width: `${s.pct}%`, background: `var(${PARTS.find((p) => p.key === s.key)!.hue})` }} />
                    ))}
                    {l.response != null && <span className="absolute top-0 h-full w-0.5 bg-ink-2" style={{ left: `${Math.min(99.5, (Number(l.response) / scale) * 100)}%` }} aria-hidden />}
                  </span>
                  <span className="text-right font-mono text-ink-2 tabular">{ms(l.response)}</span>
                </button>
              </li>
            ))}
          </ol>
          <div className="mt-2 flex flex-wrap gap-x-3 gap-y-1 text-[11px] text-muted">
            {PARTS.map((p) => (
              <span key={p.key} className="inline-flex items-center gap-1">
                <span className="size-2 rounded-sm" style={{ background: `var(${p.hue})` }} aria-hidden />
                {p.label}
              </span>
            ))}
            <span className="inline-flex items-center gap-1">
              <span className="h-2.5 w-0.5 bg-ink-2" aria-hidden />
              response
            </span>
          </div>
        </>
      )}
      {mods.length > 0 && (
        <>
          <h3 className="mb-1.5 mt-5 text-xs font-medium text-muted">Per provider</h3>
          <div className="grid gap-2">
            {mods.map((m) => {
              const l = modules![m.key];
              return (
                <div key={m.key} className="grid grid-cols-2 gap-2 rounded-xl border border-hairline p-2.5 text-xs sm:grid-cols-[minmax(0,1.3fr)_repeat(3,minmax(0,1fr))]">
                  <div className="col-span-2 flex items-center gap-2 sm:col-span-1">
                    <span className="size-2 rounded-full" style={{ background: `var(${m.hue})` }} aria-hidden />
                    <div>
                      <div className="font-medium text-ink-2">{m.name}</div>
                      <div className="text-muted">
                        {l.requests} call{l.requests === 1 ? '' : 's'}
                      </div>
                    </div>
                  </div>
                  {m.cells(l).map(([k, v]) => (
                    <div key={k}>
                      <div className="text-muted">{k}</div>
                      <div className="font-mono text-ink-2 tabular">{v}</div>
                    </div>
                  ))}
                </div>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}
