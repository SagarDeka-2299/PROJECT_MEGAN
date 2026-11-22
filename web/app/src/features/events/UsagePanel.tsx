import { Coins } from '@phosphor-icons/react';
import { cn, EmptyState } from '../../components/ui';
import { count, usd } from '../../lib/format';

const ZERO = { requests: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0, audio_ms: 0 };

/** Audio time: seconds → minutes → hours, whichever reads best. */
export function audioTime(ms: number): string {
  const s = ms / 1000;
  return s < 60 ? `${s.toFixed(1)} s` : s < 3600 ? `${(s / 60).toFixed(1)} min` : `${(s / 3600).toFixed(2)} h`;
}

/** The figures of a call's usage (per task: llm, stt, tts, judge, embed). */
export function usageFigures(u: Record<string, any> | null | undefined) {
  const [llm, stt, tts, judge, embed] = ['llm', 'stt', 'tts', 'judge', 'embed'].map((t) => ({ ...ZERO, ...(u?.[t] || {}) }));
  return {
    tokens: `${count(llm.input_tokens)} · ${count(llm.output_tokens)}`,
    cost: usd(llm.cost_usd + judge.cost_usd + embed.cost_usd + stt.cost_usd + tts.cost_usd),
    stt: audioTime(stt.audio_ms),
    tts: audioTime(tts.audio_ms),
    judge: String(judge.requests),
    calls: String(llm.requests + stt.requests + tts.requests + judge.requests + embed.requests),
    any: !!u && Object.keys(u).length > 0,
  };
}

/** What a call used: tokens, cost, audio time, provider calls. */
export function UsagePanel({ usage, className }: { usage: Record<string, any> | null | undefined; className?: string }) {
  const f = usageFigures(usage);
  if (!f.any)
    return (
      <div className={cn('grid place-items-center', className)}>
        <EmptyState icon={<Coins size={30} />} title="No usage yet">
          Tokens, audio and cost add up here as the call runs.
        </EmptyState>
      </div>
    );
  const tiles: [string, string][] = [
    ['LLM tokens in · out', f.tokens],
    ['Cost', f.cost],
    ['STT audio', f.stt],
    ['TTS audio', f.tts],
    ['System 1 calls', f.judge],
    ['Provider calls', f.calls],
  ];
  return (
    <div className={cn('overflow-y-auto px-4 py-3', className)}>
      <dl className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        {tiles.map(([k, v]) => (
          <div key={k} className="rounded-xl border border-hairline px-3 py-2.5">
            <dt className="text-xs text-muted">{k}</dt>
            <dd className="mt-1 font-display text-2xl font-light tracking-tight text-ink tabular">{v}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}
