// Everything insight knows about one call, for the History page: summary,
// intent, outcome, judged and measured quality (with its parts), the
// caller's mood line by line, emotions, issues, highlights, follow-ups, the
// reflection and the decisions the call prompted. Before the analysis is
// done it says so, with the background job's state.

import { ArrowsClockwise, Brain, CaretRight, ChatCircleText, Heart, Lightbulb, ListChecks, Sparkle, WarningCircle } from '@phosphor-icons/react';
import { useMemo, type JSX, type ReactNode } from 'react';
import { CartesianGrid, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { Badge, Button, Card, CardBody, CardHeader, Skeleton, Spinner, type Tone } from '../../components/ui';
import { api, type Decision, type Job } from '../../lib/api';
import { useTopic } from '../../lib/connection';
import { ago, clock, moodWord, signed, words } from '../../lib/format';
import { navigate } from '../../lib/router';
import { axisLabel, axisProps, ChartCard, LegendItem, useChartTheme } from './chart';
import { decisionText, KindIcon, StatusBadge } from './decisions';
import { useControl, useLoad, useOnTopic, useRpc } from './hooks';
import { ReflectionBody } from './Reflection';

const OUTCOME_TONE: Record<string, Tone> = { resolved: 'success', partially_resolved: 'warn', unresolved: 'error', abandoned: 'error', informational: 'info' };

export interface MoodPoint {
  line: number;
  at: string;
  sentiment: number;
  emotion: string;
  intensity: number;
  text: string;
}

/** The caller's lines as mood points (in order). */
export function moodPoints(affect: any[] | undefined): MoodPoint[] {
  return (affect ?? [])
    .slice()
    .sort((a, b) => a.index - b.index)
    .map((a) => ({ line: a.index + 1, at: a.at_ms === null || a.at_ms === undefined ? '' : clock(a.at_ms / 1000), sentiment: a.sentiment, emotion: a.emotion, intensity: a.intensity, text: a.text }));
}

/** Is this error the "not analysed yet" 404? */
export const notYet = (e: Error | null) => !!e && /HTTP 404/.test(e.message);

/** The analysis job for this call, if the queue knows it. */
export function findJob(jobs: Job[] | undefined, callId: string): Job | undefined {
  return jobs?.filter((j) => j.key === callId).sort((a, b) => b.id - a.id)[0];
}

export function jobWords(j: Job | undefined): string {
  if (!j) return 'Waiting for the analysis job…';
  switch (j.status) {
    case 'queued':
      return j.attempts ? `Queued again (attempt ${j.attempts + 1} of ${j.max_attempts})${j.last_error ? ` after: ${j.last_error}` : ''}` : 'Queued: it runs in a moment.';
    case 'running':
      return `Being analysed now (attempt ${j.attempts} of ${j.max_attempts})…`;
    case 'dead':
      return `The analysis failed after ${j.attempts} attempts${j.last_error ? `: ${j.last_error}` : ''}.`;
    case 'cancelled':
      return 'The analysis was cancelled.';
    case 'done':
      return 'Analysed: loading…';
  }
}

export default function CallInsightPanel({ callId }: { callId: string }): JSX.Element {
  const control = useControl();
  const insight = useLoad(() => api.insightCall(callId), [callId]);
  const pending = notYet(insight.error) && !insight.data;
  const job = useLoad(() => (pending ? api.jobs({ kind: 'insight.analyze', limit: 200 }) : Promise.resolve(null)), [pending, callId]);
  const ev = useTopic<any>('job');
  // Any insight event may concern this call (its analysis, its reflection, a consolidation changing its decisions).
  useOnTopic('insight', insight.reload);
  useOnTopic('job', (v) => {
    if (v?.key === callId) {
      job.reload();
      if (v.status === 'done') insight.reload();
    }
  });
  const { busy, run } = useRpc();

  const actions = control && (
    <div className="flex flex-wrap gap-1.5">
      <Button size="sm" variant="ghost" icon={<ArrowsClockwise size={14} />} loading={busy === 'insight.reanalyze'} onClick={() => run('insight.reanalyze', { call_id: callId }, 'Analysis queued').then(insight.reload)}>
        Re-analyse
      </Button>
      {!pending && (
        <Button size="sm" variant="ghost" icon={<Brain size={14} />} loading={busy === 'insight.reflect'} onClick={() => run('insight.reflect', { call_id: callId }, 'Reflection queued')}>
          Reflect again
        </Button>
      )}
    </div>
  );

  if (insight.loading && !insight.data && !insight.error)
    return (
      <div className="grid grid-cols-1 gap-3" aria-busy="true">
        <Skeleton className="h-24" />
        <Skeleton className="h-48" />
      </div>
    );

  if (pending) {
    const j = findJob(job.data?.jobs, callId);
    const live = ev?.key === callId ? { ...j, status: ev.status, attempts: ev.attempts, last_error: ev.error } : j;
    // No job at all for this call (insight off, or the call predates it): nothing is running.
    const none = !job.loading && !!job.data && !live;
    const failed = none || live?.status === 'dead' || live?.status === 'cancelled';
    return (
      <Card>
        <CardBody className="flex flex-wrap items-center gap-3 pt-4">
          {!failed && <Spinner size={18} className="text-accent" />}
          <div className="min-w-0 flex-1">
            <p className="text-sm font-medium text-ink">{failed ? 'Not analysed' : 'Being analysed…'}</p>
            <p className="text-xs text-muted" role="status">
              {none ? 'No analysis job is queued for this call (call insight may be off, or the call predates it); Re-analyse queues one.' : jobWords(live as Job | undefined)} Calls are analysed in the background after they end: summary, outcome, quality and the caller’s mood line by line.
            </p>
          </div>
          {actions}
        </CardBody>
      </Card>
    );
  }

  if (insight.error && !insight.data)
    return (
      <Card>
        <CardBody className="pt-4 text-sm text-error">
          Insight for this call is unavailable: {insight.error.message}
          <Button size="sm" variant="ghost" className="ml-2" onClick={insight.reload}>
            Try again
          </Button>
        </CardBody>
      </Card>
    );

  return <Insight data={insight.data} actions={actions} />;
}

function Section({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <section className="min-w-0">
      <h3 className="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-muted">
        <span aria-hidden>{icon}</span>
        {title}
      </h3>
      {children}
    </section>
  );
}

function Insight({ data, actions }: { data: any; actions: ReactNode }) {
  const t = useChartTheme();
  const a = data.analysis ?? {};
  const q = data.quality ?? { score: 0, parts: [] };
  const mood = data.mood ?? {};
  const points = useMemo(() => moodPoints(data.affect), [data.affect]);
  const emotions = Object.entries((mood.emotions ?? {}) as Record<string, number>).sort((x, y) => y[1] - x[1]);
  const decisions: Decision[] = data.decisions ?? [];
  const scoreColor = (v: number) => (v < 45 ? 'var(--error)' : v < 65 ? 'var(--warn)' : 'var(--success)');

  return (
    <div className="grid grid-cols-1 gap-3">
      <Card>
        <CardHeader icon={<Sparkle size={15} />} title="Call insight" subtitle={a.model ? `Analysed by ${a.model}` : undefined} actions={actions} />
        <CardBody className="grid grid-cols-1 gap-4">
          <p className="text-[15px] leading-relaxed text-ink">{a.summary || data.fact?.summary || 'No summary.'}</p>
          <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            <div className="col-span-2 min-w-0">
              <dt className="text-xs text-muted">Caller wanted</dt>
              <dd className="m-0 text-sm text-ink-2">{a.user_intent || '–'}</dd>
            </div>
            <div>
              <dt className="text-xs text-muted">Outcome</dt>
              <dd className="m-0 mt-0.5">
                <Badge tone={OUTCOME_TONE[a.outcome] ?? 'neutral'}>{words(a.outcome || 'unknown')}</Badge>
              </dd>
            </div>
            <div>
              <dt className="text-xs text-muted">Mood</dt>
              <dd className="m-0 text-sm text-ink-2">
                {moodWord(mood.average)} <span className="text-xs text-muted tabular">{signed(mood.average)}</span>
                {mood.start !== null && mood.start !== undefined && mood.end !== null && mood.end !== undefined && (
                  <span className="block text-xs text-muted tabular">
                    {signed(mood.start)} → {signed(mood.end)} {mood.end > mood.start ? '↑' : mood.end < mood.start ? '↓' : ''}
                  </span>
                )}
              </dd>
            </div>
          </dl>
          <div className="grid grid-cols-3 gap-3">
            {[
              ['Measured quality', q.score, '/100', 'From the measurements (parts below)'],
              ['Judged quality', a.quality, '/100', 'As the analysis model judged the transcript'],
              ['CSAT (estimated)', a.csat, '/5', 'How satisfied the caller likely was, 1–5'],
            ].map(([label, v, unit, hint]) => (
              <div key={label as string} className="rounded-xl bg-surface-2 px-3 py-2" title={hint as string}>
                <p className="truncate text-[11px] text-muted">{label}</p>
                <p className="font-display text-2xl font-light text-ink tabular">
                  {v === null || v === undefined ? '–' : unit === '/5' ? (v as number).toFixed(1) : Math.round(v as number)}
                  {v !== null && v !== undefined && <span className="ml-0.5 text-xs text-muted">{unit}</span>}
                </p>
              </div>
            ))}
          </div>
          {q.parts?.length > 0 && (
            <Section icon={<ListChecks size={13} />} title="Measured quality, part by part">
              <ul className="grid grid-cols-1 gap-2">
                {q.parts.map((p: any) => (
                  <li key={p.name} className="grid grid-cols-[minmax(0,8rem)_minmax(0,1fr)_2.5rem] items-center gap-x-3 gap-y-0.5">
                    <span className="truncate text-[13px] text-ink-2">
                      {words(p.name)} <span className="text-[10px] text-muted">×{p.weight}</span>
                    </span>
                    <span className="relative h-2 overflow-hidden rounded-full bg-surface-2" aria-hidden>
                      <span className="absolute inset-y-0 left-0 rounded-full" style={{ width: `${Math.max(2, p.score)}%`, background: scoreColor(p.score) }} />
                    </span>
                    <span className="text-right text-xs text-ink-2 tabular">{Math.round(p.score)}</span>
                    <span className="col-span-3 text-xs text-muted sm:col-start-2 sm:col-end-4">{p.why}</span>
                  </li>
                ))}
              </ul>
            </Section>
          )}
        </CardBody>
      </Card>

      <ChartCard
        title="The caller's mood, line by line"
        subtitle={a.emotion_arc ? `Arc: ${a.emotion_arc}` : 'Each dot is a caller line, coloured by its emotion'}
        icon={<Heart size={15} />}
        summary={points.length ? `${points.length} caller lines; mood went from ${signed(points[0].sentiment)} (${points[0].emotion}) to ${signed(points[points.length - 1].sentiment)} (${points[points.length - 1].emotion}); lowest ${signed(Math.min(...points.map((p) => p.sentiment)))}.` : 'No rated lines.'}
        table={{ columns: ['Line', 'At', 'Mood', 'Emotion', 'Text'], rows: points.map((p) => [p.line, p.at, signed(p.sentiment), `${p.emotion} (${Math.round(p.intensity * 100)}%)`, p.text]) }}
        height={200}
        empty={points.length ? undefined : 'No caller lines were rated.'}
        legend={
          <>
            {emotions.map(([e, n]) => (
              <LegendItem key={e} color={t.emotion[e] ?? t.muted} label={`${words(e)} ${n}`} dot />
            ))}
          </>
        }
      >
        <ResponsiveContainer width="100%" height="100%">
          <LineChart data={points} margin={{ top: 8, right: 12, bottom: 14, left: 0 }}>
            <CartesianGrid vertical={false} stroke={t.grid} />
            <XAxis dataKey="line" {...axisProps(t)} height={30} label={axisLabel('Transcript line', t, 'bottom')} />
            <YAxis {...axisProps(t)} domain={[-1, 1]} ticks={[-1, 0, 1]} width={48} label={axisLabel('Mood', t)} />
            <ReferenceLine y={0} stroke={t.muted} strokeDasharray="3 3" />
            <Tooltip
              cursor={{ stroke: t.grid }}
              content={({ active, payload }) => {
                const p = active && payload?.[0]?.payload as MoodPoint | undefined;
                if (!p) return null;
                return (
                  <div className="max-w-64 rounded-lg border border-hairline bg-surface px-2.5 py-1.5 text-xs shadow-md">
                    <p className="font-medium text-ink">
                      Line {p.line}
                      {p.at && <span className="font-normal text-muted"> · {p.at}</span>}
                    </p>
                    <p className="mt-0.5 text-body">“{p.text}”</p>
                    <p className="mt-0.5 text-muted">
                      <span style={{ color: t.emotion[p.emotion] ?? t.muted }}>●</span> {p.emotion} ({Math.round(p.intensity * 100)}%) · mood {signed(p.sentiment)}
                    </p>
                  </div>
                );
              }}
            />
            <Line
              dataKey="sentiment"
              stroke={t.muted}
              strokeWidth={1.5}
              isAnimationActive={t.animate}
              dot={(props: any) => <circle key={props.index} cx={props.cx} cy={props.cy} r={3 + (props.payload.intensity ?? 0.5) * 3} fill={t.emotion[props.payload.emotion] ?? t.muted} stroke={t.surface} strokeWidth={1.5} />}
              activeDot={{ r: 7 }}
            />
          </LineChart>
        </ResponsiveContainer>
      </ChartCard>

      <Card>
        <CardBody className="grid grid-cols-1 gap-4 pt-4 md:grid-cols-2">
          <Section icon={<WarningCircle size={13} />} title={`Issues (${a.issues?.length ?? 0})`}>
            {a.issues?.length ? (
              <ul className="grid grid-cols-1 gap-1.5">
                {a.issues.map((x: any, i: number) => (
                  <li key={i} className="text-[13px]">
                    <span className="font-medium text-ink-2">{words(x.kind)}</span>
                    {x.turn !== null && x.turn !== undefined && <span className="ml-1.5 rounded bg-surface-2 px-1 text-[11px] text-muted tabular">line {x.turn}</span>}
                    <span className="block text-body">{x.detail || '–'}</span>
                    {x.source && <span className="text-[11px] text-muted">found by {x.source === 'metrics' ? 'the measurements' : 'the analysis model'}</span>}
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-[13px] text-muted">None found.</p>
            )}
          </Section>
          <div className="grid grid-cols-1 content-start gap-4">
            <Section icon={<Lightbulb size={13} />} title="Highlights">
              {a.highlights?.length ? (
                <ul className="grid grid-cols-1 list-disc gap-0.5 pl-4 text-[13px] text-body">
                  {a.highlights.map((h: string, i: number) => (
                    <li key={i}>{h}</li>
                  ))}
                </ul>
              ) : (
                <p className="text-[13px] text-muted">None.</p>
              )}
            </Section>
            <Section icon={<ChatCircleText size={13} />} title="Follow-ups">
              {a.follow_ups?.length ? (
                <ul className="grid grid-cols-1 list-disc gap-0.5 pl-4 text-[13px] text-body">
                  {a.follow_ups.map((h: string, i: number) => (
                    <li key={i}>{h}</li>
                  ))}
                </ul>
              ) : (
                <p className="text-[13px] text-muted">None.</p>
              )}
            </Section>
            {a.topics?.length > 0 && (
              <div className="flex flex-wrap gap-1">
                {a.topics.map((tp: string) => (
                  <Badge key={tp}>{tp}</Badge>
                ))}
              </div>
            )}
          </div>
        </CardBody>
      </Card>

      <Card>
        <CardHeader icon={<Brain size={15} />} title="Reflection" subtitle={data.reflection ? `${ago(data.reflection.created_at_ms)}${data.reflection.model && data.reflection.model !== 'none' ? ` · ${data.reflection.model}` : ''}` : undefined} />
        <CardBody className="grid grid-cols-1 gap-4">
          {data.reflection ? <ReflectionBody r={data.reflection} decisions={new Map(decisions.map((d) => [d.id, d]))} /> : <p className="text-[13px] text-muted">Not reflected on yet.</p>}
          <div>
            <h3 className="mb-1.5 text-xs font-medium text-muted">Decisions this call prompted ({decisions.length})</h3>
            {decisions.length ? (
              <ul className="grid grid-cols-1 gap-1.5">
                {decisions.map((d) => (
                  <li key={d.id} className="flex flex-wrap items-center gap-2 text-[13px]">
                    <KindIcon kind={d.kind} />
                    <StatusBadge status={d.status} />
                    <span className="min-w-0 flex-1 text-ink-2">{decisionText(d)}</span>
                    <button className="text-xs text-accent hover:underline" onClick={() => navigate('insights', ['graph', d.id])}>
                      In the mind map <CaretRight size={10} className="inline" aria-hidden />
                    </button>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-[13px] text-muted">None.</p>
            )}
          </div>
        </CardBody>
      </Card>
    </div>
  );
}
