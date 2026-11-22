// The state view: the call flow and where the call has been, all from the
// call's events (live as they come, or a saved call's). Used by Live and
// History. Ported from the classic StateView / stateRun / stateGraph.

import { ReactFlow, ReactFlowProvider, applyNodeChanges, useReactFlow, useStore, type Node, type NodeChange } from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import './flows.css';
import { BracketsCurly, ChatCircleDots, CornersIn, CornersOut, FlowArrow, FrameCorners, Hash, ListBullets, MagnifyingGlassMinus, MagnifyingGlassPlus, Path, Tag, TextAa } from '@phosphor-icons/react';
import { useCallback, useEffect, useMemo, useRef, useState, type JSX, type ReactNode } from 'react';
import { cn } from '../../components/ui';
import { clock } from '../../lib/format';
import { Glyph } from './icons';
import { FLOW, FLOW_FAR, flowColor, flowGlyph, flowState, flowTitle } from './model';
import { FlowEdge, JobNode, StateNode } from './nodes';
import { flowRun, flowRunGraph, isFlow, type FlowEvent } from './run';

const VAR_ICON: Record<string, ReactNode> = { string: <TextAa size={14} />, number: <Hash size={14} />, label: <Tag size={14} />, list: <ListBullets size={14} /> };
const REFUSED: Record<string, string> = { refused: 'Refused', unknown: "Doesn't know", not_said: 'Not said' };
const nodeTypes = { state: StateNode, job: JobNode };
const edgeTypes = { link: FlowEdge };

export default function StateView({ events, flow }: { events: { t: number; type: string; data: any }[]; flow: any | null }): JSX.Element {
  if (!isFlow(flow))
    return (
      <div className="grid h-full min-h-60 place-items-center rounded-xl border border-hairline bg-canvas-soft p-6 text-center">
        <div className="grid justify-items-center gap-2">
          <ChatCircleDots size={32} className="text-muted-soft" aria-hidden />
          <p className="font-medium text-ink">Open conversation</p>
          <p className="max-w-sm text-sm text-muted">{events.length ? "This call didn't follow a flow." : "VESPER isn't following a flow. Pick one in Settings → Call flows and the call shows here, step by step."}</p>
        </div>
      </div>
    );
  return (
    <ReactFlowProvider>
      <View events={events} flow={flow} />
    </ReactFlowProvider>
  );
}

function View({ events, flow }: { events: FlowEvent[]; flow: any }) {
  const api = useReactFlow();
  const [side, setSide] = useState<'vars' | 'path' | null>(null);
  const [max, setMax] = useState(false);
  const stage = useRef<HTMLDivElement>(null);
  const zoom = useStore((st) => st.transform[2]);
  const fit = useCallback(() => api.fitView({ padding: 0.14, maxZoom: 1, duration: 200 }), [api]);
  // Only the events that move the state count (a long call has thousands).
  const stateEvents = useMemo(() => events.filter((e) => e.type.startsWith('state_') || e.type === 'conversation_ended'), [events, events.length]); // eslint-disable-line react-hooks/exhaustive-deps
  const run = useMemo(() => flowRun(flow, stateEvents, events.length > 0), [flow, stateEvents, events.length]);
  const key = JSON.stringify([flow, run.at, run.last, run.ended, [...run.seen], [...run.links], run.work]);
  const graph = useMemo(() => flowRunGraph(flow, run), [key]); // eslint-disable-line react-hooks/exhaustive-deps
  const [nodes, setNodes] = useState<Node[]>(graph.nodes);
  // Keeps what React Flow has measured: edges need it.
  useEffect(() => setNodes((was) => graph.nodes.map((n: any) => ({ ...was.find((o) => o.id === n.id), ...n }))), [graph]);
  const onNodesChange = useCallback((c: NodeChange[]) => setNodes((ns) => applyNodeChanges(c.filter((x) => x.type === 'dimensions'), ns)), []);
  // Whatever changes the room (the side panel, full window, the page's width): the whole flow fits again.
  useEffect(() => {
    if (!stage.current || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(([e]) => {
      if (e.contentRect.width) fit();
    });
    ro.observe(stage.current);
    return () => ro.disconnect();
  }, [fit]);
  useEffect(() => {
    if (!max) return;
    const esc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMax(false);
    };
    addEventListener('keydown', esc);
    return () => removeEventListener('keydown', esc);
  }, [max]);
  // The step the call reached stays in view.
  useEffect(() => {
    if (!run.at) return;
    const n = api.getNode(run.at);
    const b = stage.current?.getBoundingClientRect();
    if (!n || !b) return;
    const { x, y, zoom: z } = api.getViewport();
    const l = n.position.x * z + x;
    const t = n.position.y * z + y;
    if (l < 0 || t < 0 || l + FLOW.w * z > b.width || t + 170 * z > b.height) api.setCenter(n.position.x + FLOW.cx, n.position.y + FLOW.cy, { zoom: z, duration: 300 });
  }, [run.at, api]);

  const cur = run.at ? flowState(run.at, flow) : null;
  const vars: any[] = flow.variables || [];
  const known = vars.filter((x) => run.values[x.name] != null).length;
  const tool = (icon: ReactNode, label: string, onClick: () => void) => (
    <button type="button" aria-label={label} title={label} onClick={onClick} className="grid size-8 place-items-center rounded-full text-muted hover:bg-surface-2 hover:text-ink">
      {icon}
    </button>
  );
  const tab = (id: 'vars' | 'path', icon: ReactNode, label: string, note?: string | null) => (
    <button
      type="button"
      role="tab"
      aria-selected={side === id}
      aria-label={label}
      title={label}
      onClick={() => setSide((s) => (s === id ? null : id))}
      className={cn('grid min-h-8 w-9 place-items-center gap-0.5 rounded-lg py-1.5 transition-colors', side === id ? 'bg-accent-soft text-accent' : 'text-muted hover:bg-surface-2 hover:text-ink')}
    >
      {icon}
      {note && <small className="text-[10px] font-medium leading-none">{note}</small>}
    </button>
  );

  return (
    <div className={cn('flex h-full min-h-[360px] overflow-hidden border border-hairline bg-canvas-soft', max ? 'fixed inset-0 z-[100] rounded-none' : 'relative rounded-xl')}>
      <div ref={stage} className={cn('vflow readonly relative min-w-0 flex-1', zoom < FLOW_FAR && 'far')} style={{ '--z': Math.max(1, 12 / (16 * zoom)) } as React.CSSProperties}>
        <ReactFlow
          nodes={nodes}
          edges={graph.edges}
          nodeTypes={nodeTypes as any}
          edgeTypes={edgeTypes as any}
          onNodesChange={onNodesChange}
          nodesDraggable={false}
          nodesConnectable={false}
          elementsSelectable={false}
          nodesFocusable={false}
          edgesFocusable={false}
          deleteKeyCode={null}
          minZoom={0.1}
          maxZoom={2}
          fitView
          fitViewOptions={{ padding: 0.14, maxZoom: 1 }}
          proOptions={{ hideAttribution: true }}
        />
        <div className="fcard left-2.5 top-2.5 max-w-[calc(100%-20px)] py-1 pl-1 pr-3 text-[13px] font-medium" aria-live="polite" title={run.ended?.reason || undefined}>
          {cur ? (
            <i className="grid size-6 flex-none place-items-center rounded-full text-white" style={{ background: flowColor(cur) }}>
              <Glyph name={flowGlyph(cur)} size={14} />
            </i>
          ) : (
            <FlowArrow size={16} className="ml-1.5 text-accent" aria-hidden />
          )}
          <b className="truncate font-medium">{cur ? flowTitle(cur.name) + (run.ended ? ' · ended' : '') : 'Waiting for a call'}</b>
        </div>
        <div className="fcard bottom-2.5 left-1/2 -translate-x-1/2 p-1" role="toolbar" aria-label="State view">
          {tool(<MagnifyingGlassMinus size={16} />, 'Zoom out', () => api.zoomOut({ duration: 160 }))}
          {tool(<MagnifyingGlassPlus size={16} />, 'Zoom in', () => api.zoomIn({ duration: 160 }))}
          {tool(<FrameCorners size={16} />, 'Fit to view', fit)}
          <span className="fdivide" />
          {tool(max ? <CornersIn size={16} /> : <CornersOut size={16} />, max ? 'Back to the card (Esc)' : 'Full window', () => setMax((x) => !x))}
        </div>
      </div>
      {side && (
        <aside role="tabpanel" aria-label={side === 'vars' ? 'Variables' : 'Path'} className="absolute bottom-0 right-11 top-0 z-[6] flex w-56 flex-col gap-2 overflow-y-auto border-l border-hairline bg-surface p-3 shadow-lg sm:static sm:shadow-none">
          {side === 'vars' ? (
            <>
              <p className="flex items-baseline justify-between text-[13px] font-semibold text-ink">
                Variables{vars.length > 0 && <i className="text-xs font-medium not-italic text-muted">{`${known} of ${vars.length}`}</i>}
              </p>
              {vars.length ? (
                vars.map((x) => {
                  const off = run.refused[x.name];
                  const raw = run.values[x.name];
                  const val = raw != null ? (typeof raw === 'string' ? raw : JSON.stringify(raw)) : off ? REFUSED[off] || off : null;
                  return (
                    <div key={x.name} title={x.description} className="flex gap-2 rounded-lg bg-canvas-soft p-2">
                      <span className={cn('mt-0.5 flex-none', raw != null ? 'text-accent' : 'text-muted')}>{VAR_ICON[x.kind] ?? <BracketsCurly size={14} />}</span>
                      <div className="min-w-0">
                        <b className="block break-words text-[13px] font-medium text-ink-2">{x.name}</b>
                        <span key={String(val)} className={cn('block break-words text-[13px]', raw != null ? 'svset w-fit max-w-full font-mono text-ink' : off ? 'text-warn' : 'text-muted')}>
                          {val ?? 'Not known yet'}
                        </span>
                      </div>
                    </div>
                  );
                })
              ) : (
                <p className="text-[13px] text-muted">This flow has no variables.</p>
              )}
            </>
          ) : (
            <>
              <p className="text-[13px] font-semibold text-ink">Path</p>
              {run.trail.length ? (
                <ol className="m-0 list-none p-0">
                  {run.trail.map((p, i) => {
                    const s = flowState(p.to, flow);
                    const now = i === run.trail.length - 1 && !run.ended;
                    return (
                      <li key={i} className="relative pb-3.5 pl-[18px]">
                        <span className="absolute left-0 top-1 size-[9px] rounded-full" style={{ background: s ? flowColor(s) : 'var(--muted)', boxShadow: now ? `0 0 0 3px color-mix(in srgb, ${s ? flowColor(s) : 'var(--muted)'} 30%, transparent)` : undefined }} />
                        {i < run.trail.length - 1 && <span className="absolute bottom-0 left-1 top-4 w-px bg-hairline-strong" />}
                        {!p.note && (
                          <b className="flex justify-between gap-1.5 text-[13px] font-medium text-ink-2">
                            {flowTitle(p.to)}
                            <time className="flex-none font-mono text-[11px] font-normal text-muted">{clock(p.t / 1000)}</time>
                          </b>
                        )}
                        <span className={cn('block break-words text-xs', p.bad ? 'text-error' : 'text-muted')}>{p.reason}</span>
                      </li>
                    );
                  })}
                </ol>
              ) : (
                <p className="text-[13px] text-muted">The steps of the next call show here.</p>
              )}
            </>
          )}
        </aside>
      )}
      <div role="tablist" aria-label="Call details" aria-orientation="vertical" className="flex w-11 flex-none flex-col items-center gap-1 border-l border-hairline bg-surface py-2">
        {tab('vars', <BracketsCurly size={18} />, 'Variables', vars.length ? `${known}/${vars.length}` : null)}
        {tab('path', <Path size={18} />, 'Path')}
      </div>
    </div>
  );
}
