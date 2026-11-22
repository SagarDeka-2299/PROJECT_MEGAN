// The mind map: every decision VESPER's reflection made, the calls behind
// them, how they build on each other (refines, supersedes, reverts,
// extends) and how later calls judged them (helped, hurt). Time runs left
// to right; a click opens the decision or call in a side panel.

import '@xyflow/react/dist/style.css';
import { Background, Controls, Handle, MarkerType, MiniMap, Position, ReactFlow, type Edge, type Node, type NodeProps, type ReactFlowInstance } from '@xyflow/react';
import { Phone, X } from '@phosphor-icons/react';
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { Badge, Button, Card, CardBody, EmptyState, IconButton, Select, Skeleton, Switch, cn } from '../../components/ui';
import { useChartTheme } from '../../features/insight/chart';
import { ACTION_LABEL, actionsFor, CATEGORIES, DecideDialog, decisionText, KIND_LABEL, KindIcon, KINDS, PRIORITY_LABEL, STATUSES, statusMeta, StatusBadge, VERDICT_META, VerdictBadge, type DecideAction } from '../../features/insight/decisions';
import { useControl, useLoad, useOnTopic, useRpc } from '../../features/insight/hooks';
import { api, type Decision, type DecisionGraph } from '../../lib/api';
import { ago, moodWord, signed, words } from '../../lib/format';
import { navigate } from '../../lib/router';
import { cssVar } from '../../lib/theme';
import { callContext, callNodeId, decisionContext, DEFAULT_FILTER, filterGraph, layoutGraph, type GraphCall, type GraphFilter } from './graphLayout';

type DecisionNode = Node<{ decision: Decision }, 'decision'>;
type CallNode = Node<{ call: GraphCall }, 'call'>;

const hidden = { opacity: 0, width: 6, height: 6, border: 0, background: 'transparent' };

const DecisionCard = memo(function DecisionCard({ data, selected }: NodeProps<DecisionNode>) {
  const d = data.decision;
  const m = statusMeta(d.status);
  const dim = d.status === 'superseded' || d.status === 'rejected' || d.status === 'reverted';
  return (
    <div
      className={cn('w-[248px] rounded-xl border-2 bg-surface px-3 py-2 text-left shadow-sm', selected && 'ring-2 ring-[var(--focus)]', dim && 'opacity-80')}
      style={{ borderColor: m.color, borderStyle: d.status === 'proposed' ? 'dashed' : 'solid', borderRadius: d.kind === 'setting' ? 4 : d.kind === 'observation' ? 22 : 12 }}
      title={`${KIND_LABEL[d.kind] ?? d.kind} · ${m.label}: ${decisionText(d)}`}
    >
      <Handle type="target" position={Position.Left} id="in-left" style={hidden} isConnectable={false} />
      <Handle type="target" position={Position.Right} id="in-right" style={hidden} isConnectable={false} />
      <Handle type="source" position={Position.Left} id="out-left" style={hidden} isConnectable={false} />
      <div className="flex items-center gap-1.5 text-[11px] font-medium" style={{ color: m.color }}>
        <KindIcon kind={d.kind} size={12} />
        <span>{KIND_LABEL[d.kind] ?? words(d.kind)}</span>
        <span className="text-muted">·</span>
        <span>{m.label}</span>
        <span className="ml-auto text-muted tabular" title="Helped minus hurt">
          {d.evaluations ? (d.score > 0 ? `+${d.score}` : d.score) : ''}
        </span>
      </div>
      <p className="mt-1 line-clamp-2 text-[12px] leading-snug text-ink">{decisionText(d)}</p>
      <p className="mt-1 truncate text-[10px] text-muted">
        {words(d.category)} · {ago(d.created_at_ms)}
      </p>
    </div>
  );
});

const CallCard = memo(function CallCard({ data, selected }: NodeProps<CallNode>) {
  const c = data.call;
  const moodTone = c.sentiment === null ? 'var(--muted)' : c.sentiment >= 0.15 ? 'var(--success)' : c.sentiment <= -0.15 ? 'var(--error)' : 'var(--muted)';
  return (
    <div className={cn('w-[248px] rounded-xl border border-hairline-strong bg-surface-2 px-3 py-2 text-left', selected && 'ring-2 ring-[var(--focus)]')} title={c.summary ?? 'A call'}>
      <Handle type="source" position={Position.Left} id="out-left" style={hidden} isConnectable={false} />
      <Handle type="source" position={Position.Right} id="out-right" style={hidden} isConnectable={false} />
      <div className="flex items-center gap-1.5 text-[11px] font-medium text-ink-2">
        <Phone size={12} weight="bold" aria-hidden />
        Call · {new Date(c.started_at_ms).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })}
      </div>
      <p className="mt-1 line-clamp-2 text-[12px] leading-snug text-body">{c.summary ?? 'No summary'}</p>
      <p className="mt-1 flex gap-2 text-[10px] text-muted tabular">
        <span>Quality {Math.round(c.quality)}</span>
        <span style={{ color: moodTone }}>
          Mood {signed(c.sentiment)} ({moodWord(c.sentiment)})
        </span>
      </p>
    </div>
  );
});

const nodeTypes = { decision: DecisionCard, call: CallCard };

const DONE: Record<DecideAction, string> = { accept: 'Accepted', reject: 'Rejected', revert: 'Reverted', restore: 'Restored' };

/** "var(--success)" → its current value (the minimap paints on a canvas-like SVG without our CSS scope). */
const resolveVar = (v: string) => v.replace(/var\((--[\w-]+)\)/, (_, name: string) => cssVar(name));

const REL_DASH: Record<string, string | undefined> = { refines: undefined, extends: '2 4', supersedes: '8 4', reverts: '1 3' };

/** Nodes and edges for React Flow from the laid-out graph. */
export function toFlow(g: DecisionGraph, colors: { muted: string; grid: string; success: string; error: string; info: string; accent: string }) {
  const laid = layoutGraph(g);
  const nodes: (DecisionNode | CallNode)[] = laid.nodes.map((n) =>
    n.type === 'decision'
      ? { id: n.id, type: 'decision', position: { x: n.x, y: n.y }, data: { decision: n.decision! }, initialWidth: 248, initialHeight: 88, draggable: false, connectable: false, ariaLabel: `${KIND_LABEL[n.decision!.kind] ?? n.decision!.kind}, ${n.decision!.status}: ${decisionText(n.decision!)}` }
      : { id: n.id, type: 'call', position: { x: n.x, y: n.y }, data: { call: n.call! }, initialWidth: 248, initialHeight: 84, draggable: false, connectable: false, ariaLabel: `Call: ${n.call!.summary ?? ''}` },
  );
  const edges: Edge[] = laid.edges.map((e) => {
    if (e.kind === 'prompted') return { id: e.id, source: e.source, target: e.target, sourceHandle: 'out-left', targetHandle: 'in-left', type: 'smoothstep', style: { stroke: colors.grid, strokeWidth: 1.5 }, selectable: false, focusable: false };
    if (e.kind === 'relation') {
      const color = e.relation === 'reverts' ? colors.error : e.relation === 'supersedes' ? colors.info : colors.accent;
      return { id: e.id, source: e.source, target: e.target, sourceHandle: 'out-left', targetHandle: 'in-right', label: e.label, labelStyle: { fontSize: 10, fill: color }, labelBgStyle: { fillOpacity: 0.85 }, style: { stroke: color, strokeWidth: 1.6, strokeDasharray: REL_DASH[e.relation ?? ''] }, markerEnd: { type: MarkerType.ArrowClosed, color, width: 14, height: 14 } };
    }
    const color = e.verdict === 'helped' ? colors.success : e.verdict === 'hurt' ? colors.error : colors.muted;
    return { id: e.id, source: e.source, target: e.target, sourceHandle: 'out-left', targetHandle: 'in-right', label: e.verdict, labelStyle: { fontSize: 9, fill: color }, labelBgStyle: { fillOpacity: 0.8 }, style: { stroke: color, strokeWidth: e.verdict === 'helped' || e.verdict === 'hurt' ? 1.4 : 1, strokeDasharray: e.verdict === 'neutral' ? '4 3' : e.verdict === 'unclear' ? '1 3' : undefined, opacity: 0.85 }, markerEnd: { type: MarkerType.Arrow, color, width: 12, height: 12 } };
  });
  return { nodes, edges };
}

export function MindMapTab({ focus, onFocus }: { focus?: string; onFocus: (id: string | null) => void }) {
  const graph = useLoad(() => api.graph(500), []);
  useOnTopic('insight', graph.reload);
  const [filter, setFilter] = useState<GraphFilter>(DEFAULT_FILTER);
  const t = useChartTheme();
  const g = graph.data;
  const filtered = useMemo(() => (g ? filterGraph(g, filter) : null), [g, filter]);
  const colors = useMemo(() => ({ muted: t.muted, grid: t.text, success: t.success, error: t.error, info: t.series[0], accent: t.accent }), [t]);
  const flow = useMemo(() => (filtered ? toFlow(filtered, colors) : null), [filtered, colors]);
  const selected = focus ?? null;
  const nodes = useMemo(() => flow?.nodes.map((n) => (n.id === selected ? { ...n, selected: true } : n)) ?? [], [flow, selected]);
  // Bring a picked (or deep-linked) node into view.
  const rf = useRef<ReactFlowInstance<DecisionNode | CallNode, Edge> | null>(null);
  const [ready, setReady] = useState(false);
  useEffect(() => {
    const n = selected && ready ? flow?.nodes.find((x) => x.id === selected) : undefined;
    if (!n || !rf.current) return;
    rf.current.setCenter(n.position.x + 124, n.position.y + 44, { zoom: Math.max(rf.current.getZoom(), 0.85), duration: t.animate ? 400 : 0 });
  }, [selected, ready, flow, t.animate]);

  if (graph.loading && !g) return <Skeleton className="h-[70vh]" />;
  if (graph.error && !g) return <p className="text-sm text-error">{graph.error.message}</p>;
  if (!g || g.decisions.length === 0)
    return (
      <Card>
        <EmptyState title="No decisions yet">Each reflection on a call adds decisions here — notes for future calls, reverts, setting proposals — linked to the call that prompted them and to the earlier decisions they build on.</EmptyState>
      </Card>
    );

  const toggle = (key: 'statuses' | 'kinds', v: string) => setFilter((f) => ({ ...f, [key]: f[key].includes(v) ? f[key].filter((x) => x !== v) : [...f[key], v] }));
  const big = (flow?.nodes.length ?? 0) > 120;

  return (
    <div className="grid grid-cols-1 gap-3">
      <Card>
        <CardBody className="flex flex-wrap items-center gap-x-4 gap-y-2 pt-3">
          <fieldset className="flex flex-wrap items-center gap-1">
            <legend className="sr-only">Status</legend>
            {STATUSES.map((s) => {
              const on = filter.statuses.includes(s);
              const m = statusMeta(s);
              return (
                <button key={s} type="button" aria-pressed={on} onClick={() => toggle('statuses', s)} className={cn('inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs', on ? 'border-hairline-strong bg-surface text-ink' : 'border-transparent bg-surface-2 text-muted line-through')}>
                  <span className="size-2 rounded-full" style={{ background: m.color }} aria-hidden />
                  {m.label}
                </button>
              );
            })}
          </fieldset>
          <fieldset className="flex flex-wrap items-center gap-1">
            <legend className="sr-only">Kind</legend>
            {KINDS.map((k) => {
              const on = filter.kinds.includes(k);
              return (
                <button key={k} type="button" aria-pressed={on} onClick={() => toggle('kinds', k)} className={cn('inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs', on ? 'border-hairline-strong bg-surface text-ink' : 'border-transparent bg-surface-2 text-muted line-through')}>
                  <KindIcon kind={k} size={12} />
                  {KIND_LABEL[k]}
                </button>
              );
            })}
          </fieldset>
          <div className="w-44 shrink-0"><Select aria-label="Category" value={filter.category} onChange={(e) => setFilter((f) => ({ ...f, category: e.target.value }))} className="h-8">
            <option value="">All categories</option>
            {CATEGORIES.map((c) => (
              <option key={c} value={c}>
                {words(c)}
              </option>
            ))}
          </Select></div>
          <Switch checked={filter.evaluations} onChange={(v) => setFilter((f) => ({ ...f, evaluations: v }))} label="Verdicts from later calls" className="items-center" />
          <span className="text-xs text-muted tabular sm:ml-auto">
            {filtered?.decisions.length} decisions · {filtered?.calls.length} calls
          </span>
        </CardBody>
      </Card>

      <div className="relative grid grid-cols-1 gap-3 lg:block">
        <div className="h-[68vh] min-h-[420px] overflow-hidden rounded-[var(--radius)] border border-hairline bg-canvas-soft" role="region" aria-label="Decision graph: drag to pan, scroll or pinch to zoom, Tab to move between nodes, Enter to open one">
          <ReactFlow
            nodes={nodes}
            edges={flow?.edges ?? []}
            nodeTypes={nodeTypes}
            colorMode={t.dark ? 'dark' : 'light'}
            fitView
            fitViewOptions={{ padding: 0.15, maxZoom: 1 }}
            minZoom={0.05}
            maxZoom={1.6}
            nodesDraggable={false}
            nodesConnectable={false}
            elementsSelectable
            onlyRenderVisibleElements={big}
            onNodeClick={(_, n) => onFocus(n.id)}
            onPaneClick={() => onFocus(null)}
            onInit={(i) => {
              rf.current = i;
              setReady(true);
            }}
            proOptions={{ hideAttribution: true }}
          >
            <Background gap={24} color={t.grid} />
            <Controls showInteractive={false} position="bottom-left" />
            {!selected && (
            <MiniMap
              pannable
              zoomable
              position="bottom-right"
              ariaLabel="Overview of the decision graph"
              nodeColor={(n) => (n.type === 'call' ? t.grid : resolveVar(statusMeta((n.data as any).decision?.status ?? '').color))}
              maskColor={t.dark ? 'rgba(0,0,0,0.55)' : 'rgba(245,245,244,0.7)'}
              style={{ background: t.surface }}
            />
            )}
          </ReactFlow>
        </div>
        <Legend />
        {selected && g && <SidePanel g={g} id={selected} onClose={() => onFocus(null)} onPick={onFocus} reload={graph.reload} />}
      </div>
    </div>
  );
}

function Legend() {
  return (
    <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted lg:mt-2" aria-label="Legend">
      <span>Shape: note (rounded) · setting (square) · observation (pill) · proposed = dashed border</span>
      <span>
        Lines: <span className="text-accent">refines —</span> · <span className="text-accent">extends ┄</span> · <span className="text-info">supersedes – –</span> · <span className="text-error">reverts ⋯</span>
      </span>
      <span>
        Verdicts: <span className="text-success">helped</span> · <span className="text-error">hurt</span> · neutral/unclear (grey)
      </span>
    </div>
  );
}

function SidePanel({ g, id, onClose, onPick, reload }: { g: DecisionGraph; id: string; onClose: () => void; onPick: (id: string) => void; reload: () => void }) {
  const control = useControl();
  const { busy, run } = useRpc();
  const [action, setAction] = useState<DecideAction | null>(null);
  const isCall = id.startsWith('call:');
  const decision = isCall ? undefined : g.decisions.find((d) => d.id === id);
  const call = isCall ? g.calls.find((c) => callNodeId(c.call_id) === id) : undefined;
  if (!decision && !call) return null;
  return (
    <aside className="animate-in z-10 max-h-[68vh] overflow-auto rounded-[var(--radius)] border border-hairline bg-surface shadow-lg lg:absolute lg:right-3 lg:top-3 lg:w-[360px]" aria-label={decision ? 'Decision details' : 'Call details'}>
      <div className="sticky top-0 flex items-center gap-2 border-b border-hairline bg-surface px-4 py-2.5">
        <h2 className="flex-1 truncate text-[13px] font-medium text-ink">{decision ? decision.title : 'Call'}</h2>
        <IconButton size="sm" label="Close the panel" icon={<X size={14} />} onClick={onClose} />
      </div>
      <div className="grid grid-cols-1 gap-3 px-4 py-3 text-sm">
        {decision && <DecisionDetails g={g} d={decision} onPick={onPick} />}
        {call && <CallDetails g={g} c={call} onPick={onPick} />}
        {decision && control && actionsFor(decision.status).length > 0 && (
          <div className="flex gap-2 border-t border-hairline pt-3">
            {actionsFor(decision.status).map((a) => (
              <Button key={a} size="sm" variant={a === 'accept' || a === 'restore' ? 'primary' : 'secondary'} onClick={() => setAction(a)}>
                {ACTION_LABEL[a]}
              </Button>
            ))}
          </div>
        )}
      </div>
      <DecideDialog
        decision={decision ?? null}
        action={action}
        busy={busy === 'insight.decide'}
        onClose={() => setAction(null)}
        onDecide={async (why) => {
          if (!decision || !action) return;
          await run('insight.decide', { id: decision.id, action, why }, DONE[action]);
          setAction(null);
          reload();
        }}
      />
    </aside>
  );
}

function DecisionDetails({ g, d, onPick }: { g: DecisionGraph; d: Decision; onPick: (id: string) => void }) {
  const ctx = decisionContext(g, d.id);
  return (
    <>
      <div className="flex flex-wrap items-center gap-1.5">
        <Badge icon={<KindIcon kind={d.kind} size={12} />}>{KIND_LABEL[d.kind] ?? words(d.kind)}</Badge>
        <StatusBadge status={d.status} />
        <Badge>{words(d.category)}</Badge>
        <Badge>{PRIORITY_LABEL[d.priority] ?? `P${d.priority}`}</Badge>
      </div>
      <p className="rounded-xl bg-surface-2 px-3 py-2 text-ink">{decisionText(d)}</p>
      <dl className="grid grid-cols-1 gap-2 text-[13px]">
        <div>
          <dt className="text-xs text-muted">Why</dt>
          <dd className="m-0 text-body">{d.rationale || '–'}</dd>
        </div>
        {d.status_note && (
          <div>
            <dt className="text-xs text-muted">Status history</dt>
            <dd className="m-0 text-body">{d.status_note}</dd>
          </div>
        )}
        <div className="flex gap-4 text-xs text-muted">
          <span>Made {new Date(d.created_at_ms).toLocaleString()}</span>
          <span>by {words(d.source)}</span>
        </div>
        <div className="text-xs text-muted tabular">
          Score {d.score > 0 ? `+${d.score}` : d.score} over {d.evaluations} judged call{d.evaluations === 1 ? '' : 's'}
        </div>
      </dl>
      {d.call_id && (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="secondary" onClick={() => navigate('history', [d.call_id!])}>
            Open the call
          </Button>
          {g.calls.some((c) => c.call_id === d.call_id) && (
            <Button size="sm" variant="ghost" onClick={() => onPick(callNodeId(d.call_id!))}>
              Show it in the map
            </Button>
          )}
        </div>
      )}
      {(ctx.outgoing.length > 0 || ctx.incoming.length > 0) && (
        <div>
          <h3 className="mb-1 text-xs font-medium text-muted">Related decisions</h3>
          <ul className="grid grid-cols-1 gap-1">
            {ctx.outgoing.map((r, i) => (
              <li key={`o${i}`}>
                <button className="text-left text-[13px] hover:underline" onClick={() => r.decision && onPick(r.decision.id)}>
                  <span className="text-muted">{r.relation} →</span> {r.decision?.title ?? 'an older decision'}
                </button>
              </li>
            ))}
            {ctx.incoming.map((r, i) => (
              <li key={`i${i}`}>
                <button className="text-left text-[13px] hover:underline" onClick={() => r.decision && onPick(r.decision.id)}>
                  <span className="text-muted">← {r.relation} by</span> {r.decision?.title ?? 'a newer decision'}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
      <div>
        <h3 className="mb-1 text-xs font-medium text-muted">Verdicts from later calls ({ctx.evaluations.length})</h3>
        {ctx.evaluations.length === 0 ? (
          <p className="text-xs text-muted">No later call has judged it yet.</p>
        ) : (
          <ul className="grid grid-cols-1 gap-2">
            {ctx.evaluations.map((e, i) => (
              <li key={i} className="rounded-lg border-l-2 pl-2" style={{ borderColor: VERDICT_META[e.verdict]?.color ?? 'var(--muted)' }}>
                <div className="flex items-center gap-2">
                  <VerdictBadge verdict={e.verdict} />
                  <button className="text-xs text-accent hover:underline" onClick={() => navigate('history', [e.call_id])}>
                    {ago(e.created_at_ms)}, open call
                  </button>
                </div>
                <p className="mt-0.5 text-xs text-body">{e.evidence}</p>
              </li>
            ))}
          </ul>
        )}
      </div>
    </>
  );
}

function CallDetails({ g, c, onPick }: { g: DecisionGraph; c: GraphCall; onPick: (id: string) => void }) {
  const ctx = callContext(g, c.call_id);
  return (
    <>
      <p className="text-body">{c.summary ?? 'No summary'}</p>
      <p className="text-xs text-muted tabular">
        {new Date(c.started_at_ms).toLocaleString()} · quality {Math.round(c.quality)} · mood {signed(c.sentiment)} ({moodWord(c.sentiment)})
      </p>
      <Button size="sm" variant="secondary" onClick={() => navigate('history', [c.call_id])} className="justify-self-start">
        Open in History
      </Button>
      <div>
        <h3 className="mb-1 text-xs font-medium text-muted">Decisions it prompted ({ctx.prompted.length})</h3>
        <ul className="grid grid-cols-1 gap-1">
          {ctx.prompted.map((d) => (
            <li key={d.id}>
              <button className="flex items-center gap-1.5 text-left text-[13px] hover:underline" onClick={() => onPick(d.id)}>
                <span className="size-2 shrink-0 rounded-full" style={{ background: statusMeta(d.status).color }} aria-hidden />
                {d.title} <span className="text-xs text-muted">({statusMeta(d.status).label})</span>
              </button>
            </li>
          ))}
          {!ctx.prompted.length && <li className="text-xs text-muted">None.</li>}
        </ul>
      </div>
      <div>
        <h3 className="mb-1 text-xs font-medium text-muted">Verdicts it gave ({ctx.judged.length})</h3>
        <ul className="grid grid-cols-1 gap-1.5">
          {ctx.judged.map((e, i) => (
            <li key={i}>
              <button className="text-left text-[13px] hover:underline" onClick={() => onPick(e.decision_id)}>
                <VerdictBadge verdict={e.verdict} /> {e.decision?.title ?? e.decision_id}
              </button>
              <p className="text-xs text-muted">{e.evidence}</p>
            </li>
          ))}
          {!ctx.judged.length && <li className="text-xs text-muted">None.</li>}
        </ul>
      </div>
    </>
  );
}
