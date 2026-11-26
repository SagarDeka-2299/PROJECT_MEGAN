// The pieces React Flow draws: a disc per element, a disc per job, and the
// chains of dots between them. Shared by the editor and the state view.

import { BaseEdge, Handle, Position, useConnection as useLinking, useInternalNode, useStore, type ConnectionLineComponentProps, type EdgeProps, type NodeProps } from '@xyflow/react';
import { PhoneIncoming, Plus, WarningCircle } from '@phosphor-icons/react';
import { useEffect, useState, type MouseEvent } from 'react';
import { centre, dots, flowingStyle, hiddenAngles, linkShape } from './geometry';
import { Glyph } from './icons';
import { FLOW, flowColor, flowEar, flowGlyph, flowJobLook, flowJobTitle, flowKind, flowLinked, flowOpenEnd, flowState, flowTakes, flowTitle, type FlowDef, type Link } from './model';

// ── One tooltip for every link, following the mouse ──

let tipEl: HTMLDivElement | null = null;
export function tip(text?: string, e?: { clientX: number; clientY: number }) {
  if (typeof document === 'undefined') return;
  if (!tipEl) {
    tipEl = document.createElement('div');
    tipEl.className = 'ftip';
    tipEl.setAttribute('role', 'tooltip');
    document.body.append(tipEl);
  }
  tipEl.hidden = !text;
  if (!text || !e) return;
  tipEl.textContent = text;
  tipEl.style.left = `${Math.min(e.clientX + 14, innerWidth - tipEl.offsetWidth - 8)}px`;
  tipEl.style.top = `${Math.max(8, e.clientY - tipEl.offsetHeight - 12)}px`;
}
const hover = (when: string, setFlowing: (v: boolean) => void) => ({
  onMouseEnter: (e: MouseEvent) => {
    setFlowing(true);
    tip(when, e);
  },
  onMouseMove: (e: MouseEvent) => tip(when, e),
  onMouseLeave: () => {
    setFlowing(false);
    tip();
  },
});

function Hidden({ angles }: { angles: number[] }) {
  return (
    <>
      {angles.map((a, i) => (
        <span key={i} className="fhidden" style={{ transform: `rotate(${a}deg) translateX(58px)` }} />
      ))}
    </>
  );
}

function Label({ title, problems }: { title: string; problems?: number }) {
  return (
    <div className="flabel">
      <b>{title}</b>
      {!!problems && (
        <span className="fwarn" title={`${problems} to fix`}>
          <WarningCircle size={16} weight="fill" aria-label={`${problems} to fix`} />
        </span>
      )}
    </div>
  );
}

export interface StepData {
  state: any;
  def: FlowDef;
  links: Link[];
  problems?: number;
  /** State view: '' | 'idle' | 'seen' | 'now'. */
  mode?: string;
  addNext?: (id: string, e: MouseEvent) => void;
  hoverAdd?: (id: string, e: MouseEvent) => void;
  leaveAdd?: () => void;
  [key: string]: unknown;
}

/** An element in the editor: its disc, a + to add what comes next (or drag a link from). */
export function FlowNode({ id, data, selected }: NodeProps & { data: StepData }) {
  const s = data.state;
  const kind = flowKind(s);
  const angles: number[] = JSON.parse(useStore((st) => hiddenAngles(st.nodeLookup as any, id, data.links)));
  // While a link is being drawn: this disc's circle faces the other end of it.
  const live = useLinking((k: any) => {
    if (!k.inProgress) return 'idle';
    const isFrom = k.fromNode?.id === id;
    const isTo = k.isValid && k.toNode?.id === id;
    if (!isFrom && !isTo) return 'linking';
    const joined = k.isValid && k.toNode;
    const a = centre(k.fromNode);
    const b = joined ? centre(k.toNode) : k.to;
    const l = linkShape(a, b, joined && flowLinked(k.toNode.id, k.fromNode.id, data.def) ? 44 : 0);
    return `${isFrom ? 'from' : 'to'} ${Math.round(((isFrom ? l.out : l.into) * 180) / Math.PI)}`;
  });
  const [liveRole, liveAngle] = live.split(' ');
  const shown = liveAngle == null ? angles : [...angles, +liveAngle];
  return (
    <div className={`fnode k-${kind} ${selected || liveRole === 'to' ? 'on' : ''} ${liveRole !== 'idle' ? 'linking' : ''}`} style={{ '--c': flowColor(s) } as React.CSSProperties} aria-label={flowTitle(s.name)}>
      <Handle type="target" position={Position.Left} className="fhandle" isConnectableEnd={flowTakes(s) || kind === 'gather'} isConnectableStart={false} />
      <div className="fdisc">
        <Hidden angles={shown} />
        {flowEar(s) ? (
          <Handle
            type="source"
            position={Position.Right}
            className={`fhandle fear ${flowOpenEnd(s) ? 'leaf' : ''}`}
            isConnectableEnd={false}
            onClick={(e) => {
              e.stopPropagation();
              data.addNext?.(id, e);
            }}
            onMouseEnter={(e) => data.hoverAdd?.(id, e)}
            onMouseLeave={() => data.leaveAdd?.()}
            aria-label="Add what comes next, or drag to connect"
          >
            <Plus size={14} weight="bold" />
          </Handle>
        ) : (
          <Handle type="source" position={Position.Right} className="fhandle" isConnectable={false} />
        )}
        <div className="fmain">
          <span className="fglyph">
            <Glyph name={flowGlyph(s)} size={58} />
          </span>
        </div>
        {s.name === 'acknowledge' && (
          <span className="fbadge" title="Calls start here">
            <PhoneIncoming size={24} weight="fill" />
          </span>
        )}
      </div>
      <Label title={flowTitle(s.name)} problems={data.problems} />
    </div>
  );
}

/** One job of parallel work (editor and state view). */
export function JobNode({ id, data, selected }: NodeProps & { data: { work: any; index: number; links: Link[]; problems?: number; mode?: string } }) {
  const w = data.work;
  const angles: number[] = JSON.parse(useStore((st) => hiddenAngles(st.nodeLookup as any, id, data.links)));
  return (
    <div className={`fnode k-job ${selected ? 'on' : ''} ${data.mode || ''}`} style={{ '--c': flowJobLook(w).color } as React.CSSProperties} aria-label={flowJobTitle(w, data.index)}>
      <Handle type="target" position={Position.Left} className="fhandle" isConnectable={false} />
      <Handle type="source" position={Position.Right} className="fhandle" isConnectable={false} />
      <div className="fdisc">
        <Hidden angles={angles} />
        <div className="fmain">
          <Glyph name={flowJobLook(w).icon} size={58} />
        </div>
      </div>
      <Label title={flowJobTitle(w, data.index)} problems={data.problems} />
    </div>
  );
}

/** An element in the state view: read only, idle, visited or where the call is now. */
export function StateNode({ id, data }: NodeProps & { data: StepData }) {
  const s = data.state;
  const angles: number[] = JSON.parse(useStore((st) => hiddenAngles(st.nodeLookup as any, id, data.links)));
  return (
    <div className={`fnode k-${flowKind(s)} ${data.mode || ''}`} style={{ '--c': flowColor(s) } as React.CSSProperties} aria-label={flowTitle(s.name) + (data.mode === 'now' ? ': the call is here' : '')}>
      <Handle type="target" position={Position.Left} className="fhandle" isConnectable={false} />
      <Handle type="source" position={Position.Right} className="fhandle" isConnectable={false} />
      <div className="fdisc">
        <Hidden angles={angles} />
        <div className="fmain">
          <span className="fglyph">
            <Glyph name={flowGlyph(s)} size={58} />
          </span>
        </div>
        {s.name === 'acknowledge' && (
          <span className="fbadge" title="Calls start here">
            <PhoneIncoming size={24} weight="fill" />
          </span>
        )}
      </div>
      <Label title={flowTitle(s.name)} />
    </div>
  );
}

export interface LinkData {
  when: string;
  bend: number;
  from: string;
  to: string;
  /** State view: '' | 'idle' | 'seen' | 'now'. */
  mode?: string;
  [key: string]: unknown;
}

/** A link: a chain of dots, coloured from one end to the other; hovered, they run and say when it is followed. */
export function FlowEdge({ id, source, target, selected, data }: EdgeProps & { data: LinkData }) {
  const a = useInternalNode(source);
  const b = useInternalNode(target);
  const [flowing, setFlowing] = useState(false);
  useEffect(() => () => tip(), []);
  if (!a || !b) return null;
  const l = linkShape(centre(a as any), centre(b as any), data.bend);
  const ds = dots(l.from, l.c, l.to, data.from, data.to);
  const still = data.mode !== undefined;
  return (
    <g {...hover(data.when, setFlowing)}>
      <g className={`fdots ${selected ? 'on' : ''} ${data.mode || ''} ${flowing ? 'flowing' : ''}`}>
        {ds.map((d, i) => (
          <circle key={i} cx={d.x} cy={d.y} r={selected ? 7 : 6} fill={d.fill} style={flowing ? flowingStyle(i, ds.length) : still ? { animationDelay: `${i * 50}ms` } : undefined} />
        ))}
      </g>
      <BaseEdge id={id} path={`M ${l.from.x} ${l.from.y} Q ${l.c.x} ${l.c.y} ${l.to.x} ${l.to.y}`} interactionWidth={34} style={{ stroke: 'transparent' }} />
    </g>
  );
}

/** The link being drawn, from a disc to the pointer (or the disc it would join). */
export function linkPreview(def: () => FlowDef) {
  return function FlowLinkPreview({ fromNode, toNode, toX, toY, connectionStatus }: ConnectionLineComponentProps) {
    const a = centre(fromNode as any);
    const joined = connectionStatus === 'valid' && toNode;
    const end = joined ? centre(toNode as any) : { x: toX, y: toY };
    if (!joined && Math.hypot(end.x - a.x, end.y - a.y) < FLOW.reach + 8) return null;
    const d = def();
    const source = flowState(fromNode.id, d);
    const target = joined ? flowState(toNode!.id, d) : null;
    if (!source) return null;
    const l = linkShape(a, end, target && flowLinked(target.name, source.name, d) ? 44 : 0);
    const ds = dots(l.from, l.c, joined ? l.to : end, flowColor(source), target ? flowColor(target) : flowColor(source));
    return (
      <g className="fdots">
        {ds.map((p, i) => (
          <circle key={i} cx={p.x} cy={p.y} r={6} fill={p.fill} />
        ))}
      </g>
    );
  };
}
