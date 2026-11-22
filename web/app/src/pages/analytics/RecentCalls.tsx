// The period's latest analysed calls; a row opens the call in History.

import { ListBullets, X } from '@phosphor-icons/react';
import { Badge, Card, CardBody, CardHeader, IconButton, type Tone } from '../../components/ui';
import { navigate } from '../../lib/router';
import { ago, duration, moodWord, signed, words } from '../../lib/format';
import { CHANNEL_LABEL, OUTCOME_LABEL } from './shape';

const OUTCOME_TONE: Record<string, Tone> = { resolved: 'success', partially_resolved: 'warn', unresolved: 'error', abandoned: 'error', informational: 'info' };

/** Calls whose summary mentions every word of `topic` (the facts carry no topic list). */
export function matchesTopic(summary: string | null | undefined, topic: string | null): boolean {
  if (!topic) return true;
  const s = (summary ?? '').toLowerCase();
  return topic
    .toLowerCase()
    .split(/\s+/)
    .filter((w) => w.length > 2)
    .every((w) => s.includes(w.replace(/s$/, '')));
}

export function RecentCalls({ calls, filter, onClearFilter }: { calls: any[]; filter: string | null; onClearFilter: () => void }) {
  const shown = calls.filter((c) => matchesTopic(c.summary, filter));
  return (
    <Card>
      <CardHeader
        icon={<ListBullets size={15} />}
        title="Recent calls"
        subtitle={filter ? `Summaries mentioning “${filter}” (${shown.length} of ${calls.length})` : 'The latest analysed calls in the period · open one in History'}
        actions={filter ? <IconButton size="sm" label="Clear the topic filter" icon={<X size={14} />} onClick={onClearFilter} /> : undefined}
      />
      <CardBody className="px-0 pb-1">
        {shown.length === 0 ? (
          <p className="px-4 py-6 text-center text-sm text-muted">{filter ? 'No recent call summary mentions this topic.' : 'No calls in this period.'}</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-0 text-left text-[13px] tabular">
              <caption className="sr-only">Recent calls: when, duration, channel, quality, mood, outcome and summary. Choose a row to open the call.</caption>
              <thead className="text-xs text-muted">
                <tr className="border-b border-hairline">
                  <th scope="col" className="w-px whitespace-nowrap px-4 py-2 font-medium">When</th>
                  <th scope="col" className="w-px whitespace-nowrap hidden px-2 py-2 font-medium sm:table-cell">Duration</th>
                  <th scope="col" className="w-px whitespace-nowrap hidden px-2 py-2 font-medium md:table-cell">Channel</th>
                  <th scope="col" className="w-px whitespace-nowrap px-2 py-2 font-medium">Quality</th>
                  <th scope="col" className="w-px whitespace-nowrap hidden px-2 py-2 font-medium sm:table-cell">Mood</th>
                  <th scope="col" className="w-px whitespace-nowrap hidden px-2 py-2 font-medium lg:table-cell">Outcome</th>
                  <th scope="col" className="px-2 py-2 pr-4 font-medium">Summary</th>
                </tr>
              </thead>
              <tbody>
                {shown.map((c) => {
                  const open = () => navigate('history', [c.call_id]);
                  const q = typeof c.quality === 'number' ? c.quality : null;
                  return (
                    <tr
                      key={c.call_id}
                      tabIndex={0}
                      role="link"
                      aria-label={`Open the call from ${new Date(c.started_at_ms).toLocaleString()}`}
                      onClick={open}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') {
                          e.preventDefault();
                          open();
                        }
                      }}
                      className="cursor-pointer border-b border-hairline last:border-0 hover:bg-surface-2 focus-visible:bg-surface-2"
                    >
                      <td className="whitespace-nowrap px-4 py-2 text-ink-2" title={new Date(c.started_at_ms).toLocaleString()}>
                        {ago(c.started_at_ms)}
                      </td>
                      <td className="hidden whitespace-nowrap px-2 py-2 text-body sm:table-cell">{duration((c.duration_ms ?? 0) / 1000)}</td>
                      <td className="hidden whitespace-nowrap px-2 py-2 text-body md:table-cell">{CHANNEL_LABEL[c.channel] ?? words(c.channel)}</td>
                      <td className="whitespace-nowrap px-2 py-2">
                        {q === null ? (
                          '–'
                        ) : (
                          <span className="inline-flex items-center gap-1.5">
                            <span className="relative h-1.5 w-10 overflow-hidden rounded-full bg-surface-2" aria-hidden>
                              <span className="absolute inset-y-0 left-0 rounded-full" style={{ width: `${q}%`, background: q < 45 ? 'var(--error)' : q < 65 ? 'var(--warn)' : 'var(--success)' }} />
                            </span>
                            <span className="text-ink-2">{Math.round(q)}</span>
                          </span>
                        )}
                      </td>
                      <td className="hidden whitespace-nowrap px-2 py-2 sm:table-cell" title={c.dominant_emotion ? `Mostly ${c.dominant_emotion}` : undefined}>
                        <span className="text-ink-2">{moodWord(c.sentiment_avg)}</span> <span className="text-xs text-muted">{signed(c.sentiment_avg)}</span>
                        {c.dominant_emotion && <span className="ml-1 text-xs text-muted">· {c.dominant_emotion}</span>}
                      </td>
                      <td className="hidden whitespace-nowrap px-2 py-2 lg:table-cell">
                        <Badge tone={OUTCOME_TONE[c.outcome] ?? 'neutral'}>{OUTCOME_LABEL[c.outcome] ?? words(c.outcome ?? 'unknown')}</Badge>
                      </td>
                      <td className="max-w-0 px-2 py-2 pr-4 text-body">
                        <span className="block truncate" title={c.summary ?? undefined}>
                          {c.summary || <span className="text-muted">No summary</span>}
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </CardBody>
    </Card>
  );
}
