// The call flow editor: discs on a canvas (React Flow, bundled), linked by
// dragging from a disc's + or by its menu, with a side panel for whatever is
// picked, undo and redo, tidy up, and what is left to fix (classic FlowApp).

import { ReactFlow, ReactFlowProvider, applyNodeChanges, useReactFlow, useStore, type Node, type NodeChange } from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import './flows.css';
import {
  ArrowClockwise,
  ArrowCounterClockwise,
  ArrowLeft,
  BracketsCurly,
  CaretRight,
  CheckCircle,
  Copy,
  CornersOut,
  FloppyDisk,
  FlowArrow,
  LockSimple,
  MagicWand,
  MagnifyingGlassMinus,
  MagnifyingGlassPlus,
  PhoneCall,
  Plus,
  SlidersHorizontal,
  Trash,
  TreeStructure,
  WarningCircle,
} from '@phosphor-icons/react';
import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from 'react';
import { Button, Input, cn } from '../../components/ui';
import { connection } from '../../lib/connection';
import { FField, JobForm, Note, Panel, SchemasPanel, VariablesPanel, formFor, type FormCtx } from './forms';
import { Glyph } from './icons';
import {
  FLOW_FAR,
  FLOW_FORK_GAP,
  FLOW_JOB,
  FLOW_KINDS,
  FLOW_REQUIRED,
  clone,
  flowAll,
  flowBlank,
  flowCanLink,
  flowEar,
  flowJobAt,
  flowJobNodes,
  flowJoin,
  flowKind,
  flowLinkEnds,
  flowLinked,
  flowLinks,
  flowPicked,
  flowPickedId,
  flowProblems,
  flowRemove,
  flowState,
  flowTakes,
  flowTidy,
  flowUniqueName,
  flowWays,
  flowWhere,
  type FlowDef,
  type Kind,
  type Picked,
  type ToolLike,
} from './model';
import { FlowEdge, FlowNode, JobNode, linkPreview } from './nodes';
import { useStepModels } from './stepModel';

export interface FlowEditorProps {
  def: FlowDef;
  /** The built-in example: shown, not changed. */
  locked: boolean;
  tools: ToolLike[];
  onChange: (def: FlowDef) => void;
  dirty: boolean;
  saving: boolean;
  onSave: () => void;
  onDiscard: () => void;
  onBack: () => void;
  onDuplicate: () => void;
  /** Rename the flow; false when the name is taken. */
  onRename: (to: string) => boolean;
  onDelete: () => void;
  /** The flow calls follow, and choosing this one. */
  inUse: boolean;
  saved: boolean;
  onUse: () => void;
  /** The settings (draft and saved): which models AI steps run on. */
  settings?: { cfg?: any; base?: any } | null;
}

export default function FlowEditor(props: FlowEditorProps) {
  return (
    <ReactFlowProvider>
      <Editor {...props} />
    </ReactFlowProvider>
  );
}

const nodeTypes = { state: FlowNode, job: JobNode };
const edgeTypes = { transition: FlowEdge };
type Adding = { x: number; y: number; at: { x: number; y: number }; from?: string; hover?: boolean; above?: boolean };

function Editor({ def, locked, tools, onChange, dirty, saving, onSave, onDiscard, onBack, onDuplicate, onRename, onDelete, inUse, saved, onUse, settings }: FlowEditorProps) {
  const models = useStepModels(settings);
  const api = useReactFlow();
  const zoom = useStore((st) => st.transform[2]);
  const stage = useRef<HTMLDivElement>(null);
  const [selected, setSelected] = useState<Picked | null>(null);
  const [pane, setPane] = useState<'variables' | 'schemas' | 'problems' | 'settings' | null>(null);
  const [adding, setAdding] = useState<Adding | null>(null);
  const defRef = useRef(def);
  defRef.current = def;
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  const problems = useMemo(() => flowProblems(clone(def), tools), [def, tools]);
  const ready = !problems.length;

  // Every change: one undo step (typing in one go is one step).
  const history = useRef<{ back: string[]; forward: string[] }>({ back: [], forward: [] });
  const lastChange = useRef(0);
  const [, bump] = useState(0);
  const change = useCallback(
    (fn: (d: FlowDef) => void) => {
      if (locked) return;
      const now = Date.now();
      const hs = history.current;
      const was = JSON.stringify(defRef.current);
      if (now - lastChange.current > 700 || !hs.back.length) {
        hs.back.push(was);
        if (hs.back.length > 80) hs.back.shift();
      }
      lastChange.current = now;
      hs.forward = [];
      const d = clone(defRef.current);
      fn(d);
      defRef.current = d;
      onChange(d);
    },
    [locked, onChange],
  );
  const step = useCallback(
    (from: 'back' | 'forward', to: 'back' | 'forward') => {
      const hs = history.current;
      if (!hs[from].length) return;
      hs[to].push(JSON.stringify(defRef.current));
      const was = JSON.parse(hs[from].pop()!);
      // A rename can't be undone here: the flow keeps its current name.
      was.name = defRef.current.name;
      defRef.current = was;
      onChange(was);
      bump((x) => x + 1);
    },
    [onChange],
  );
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== 'z' || (e.target as HTMLElement).closest?.('input, textarea, select')) return;
      e.preventDefault();
      if (e.shiftKey) step('forward', 'back');
      else step('back', 'forward');
    };
    addEventListener('keydown', key);
    return () => removeEventListener('keydown', key);
  }, [step]);

  const fit = useCallback(() => api.fitView({ padding: 0.24, maxZoom: 1, duration: 240 }), [api]);
  useEffect(() => {
    const t = setTimeout(fit, 80);
    return () => clearTimeout(t);
  }, [def.name, fit]);

  // ── The + menu ──
  const addTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const linking = useRef(false);
  const stayAdd = () => clearTimeout(addTimer.current);
  const leaveAdd = () => {
    stayAdd();
    addTimer.current = setTimeout(() => setAdding((a) => (a?.hover ? null : a)), 240);
  };

  const links = useMemo(() => flowLinks(def), [def]);
  const statesKey = JSON.stringify(flowAll(def)) + JSON.stringify(def.forks);
  const liveRef = useRef<Node[]>([]);
  const freeSpot = (x: number, y: number) => {
    while (liveRef.current.some((n) => Math.abs(n.position.x - x) < 200 && Math.abs(n.position.y - y) < 200)) y += 240;
    return { x, y };
  };
  const addNext = (from: string, e: MouseEvent) => {
    const me = liveRef.current.find((n) => n.id === from);
    if (!me) return;
    stayAdd();
    setAdding({ x: e.clientX, y: e.clientY, at: freeSpot(me.position.x + 340, me.position.y), from });
  };
  const hoverAdd = (from: string, e: MouseEvent) => {
    const me = liveRef.current.find((n) => n.id === from);
    if (!me || linking.current || !stage.current) return;
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const room = stage.current.getBoundingClientRect().right - r.right > 290;
    stayAdd();
    setAdding((was) => (was && !was.hover ? was : { x: room ? r.right + 10 : r.left - 270, y: r.top - 24, at: freeSpot(me.position.x + 340, me.position.y), from, hover: true }));
  };
  const handlers = useRef({ addNext, hoverAdd, leaveAdd });
  handlers.current = { addNext, hoverAdd, leaveAdd };

  const nodes = useMemo(() => {
    const where = flowWhere(def);
    const sel = flowPickedId(selected);
    const steps: Node[] = flowAll(def).map((s) => ({
      id: s.name,
      type: 'state',
      position: where(s),
      selected: sel === s.name,
      data: {
        state: s,
        def,
        links,
        problems: problems.filter((p) => p.node === s.name && p.job == null).length,
        addNext: (id: string, e: MouseEvent) => handlers.current.addNext(id, e),
        hoverAdd: (id: string, e: MouseEvent) => handlers.current.hoverAdd(id, e),
        leaveAdd: () => handlers.current.leaveAdd(),
      },
    }));
    const jobs = flowJobNodes(def, where, (f, _w, i) => ({ links, problems: problems.filter((p) => p.node === f.name && p.job === i).length })).map((n: any) => ({ ...n, selected: sel === n.id }));
    return [...steps, ...jobs];
  }, [statesKey, selected, problems, links]); // eslint-disable-line react-hooks/exhaustive-deps
  const edges = useMemo(
    () => links.map((l) => ({ id: `${l.from}|${l.key}`, source: l.from, target: l.to, type: 'transition', selected: flowPickedId(selected) === l.from, data: { when: l.when, bend: l.bend, ...flowLinkEnds(l, def) } })),
    [links, selected, def],
  );
  const [liveNodes, setLiveNodes] = useState<Node[]>(nodes);
  liveRef.current = liveNodes;
  // Keeps what React Flow has measured: edges need it.
  useEffect(() => setLiveNodes((was) => nodes.map((n) => ({ ...was.find((o) => o.id === n.id), ...n }))), [nodes]);
  // Jobs follow their parallel work and Combine as those are dragged.
  const onNodesChange = useCallback(
    (c: NodeChange[]) =>
      setLiveNodes((ns) => {
        const next = applyNodeChanges(
          c.filter((x) => x.type !== 'remove' && x.type !== 'select'),
          ns,
        );
        const at = (id: string) => next.find((n) => n.id === id)?.position;
        const moved = new Set(c.filter((x) => x.type === 'position').map((x: any) => x.id));
        return next.map((n: any) =>
          n.type === 'job' && !n.data.work.position && (moved.has(n.data.fork) || moved.has(n.data.gather)) ? { ...n, position: flowJobAt(at(n.data.fork)!, at(n.data.gather), n.data.index, n.data.count) } : n,
        );
      }),
    [],
  );

  const addTransition = useCallback(
    (source: string, target: string) => {
      const d = defRef.current;
      if (source === target) return connection.notify("A step can't lead to itself");
      const s = flowState(source, d);
      const t = flowState(target, d);
      if (s && !t) return connection.notify('Nothing can lead here');
      if (!s || !t || !flowEar(s)) return connection.notify('This one has nowhere more to go');
      if (flowLinked(source, target, d)) {
        connection.notify('These steps are already linked');
        setSelected({ node: source });
        setPane(null);
        return;
      }
      if (!flowCanLink(s, t, d)) return connection.notify(flowKind(s) === 'fork' ? 'Parallel work leads to a Combine' : !flowTakes(t) ? 'Nothing can lead here' : 'A step has one way in. Lead them through a Combine');
      change((x) => flowJoin(flowState(source, x), target));
      setSelected({ node: source });
      setPane(null);
    },
    [change],
  );

  /** New: a step or a branch, or parallel work with its Combine beside it; or a job. */
  const addElement = (kind: Kind | 'job', position: { x: number; y: number }, from?: string) => {
    const d0 = defRef.current;
    if (kind === 'job') {
      const sel = selectedRef.current;
      const fork = from || (sel && flowKind(flowState(sel.node, d0) || {}) === 'fork' ? sel.node : d0.forks.at(-1)?.name);
      if (!fork) return;
      change((d) => flowState(fork, d).work.push(flowBlank.job()));
      setAdding(null);
      setSelected({ node: fork, job: flowState(fork, d0).work.length });
      setPane(null);
      setTimeout(fit, 160);
      return;
    }
    const at = [Math.round(position.x), Math.round(position.y)];
    const name = flowUniqueName(FLOW_KINDS[kind].base, d0);
    change((d) => {
      if (kind === 'fork') {
        const gather = flowUniqueName(FLOW_KINDS.gather.base, d);
        d.forks.push(flowBlank.fork(name, { position: at, gather }));
        d.gathers.push(flowBlank.gather(gather, { position: [at[0] + FLOW_FORK_GAP, at[1]] }));
      } else (d[FLOW_KINDS[kind].list] ||= []).push((flowBlank as any)[kind](name, { position: at }));
      const waiting = kind === 'gather' && !from && d.forks.find((f: any) => !f.gather);
      if (from || waiting) flowJoin(from ? flowState(from, d) : waiting, name);
    });
    setAdding(null);
    setSelected({ node: name });
    setPane(null);
    setTimeout(fit, 160);
  };

  const removeNode = useCallback(
    (name: string) => {
      const d0 = defRef.current;
      const s = flowState(name, d0);
      if (!s) return;
      if (FLOW_REQUIRED[name]) return connection.notify("This step is required, so it can't be deleted");
      const gone = new Set([name, ...(flowKind(s) === 'fork' && s.gather && flowWays(s.gather, d0) === 1 ? [s.gather] : [])]);
      change((d) => flowRemove(d, gone));
      setSelected(null);
    },
    [change],
  );
  const removeJob = useCallback(
    (fork: string, i: number) => {
      if (flowState(fork, defRef.current).work.length < 2) return connection.notify('Parallel work needs at least one job');
      change((d) => flowState(fork, d).work.splice(i, 1));
      setSelected({ node: fork });
    },
    [change],
  );

  const openPane = (p: typeof pane) => {
    setSelected(null);
    setPane((x) => (x === p ? null : p));
  };
  const ctx: FormCtx = { def, locked, tools, change, models, pane: (p) => openPane(p), select: (p) => (setSelected(p), setPane(null)), close: () => (setSelected(null), setPane(null)) };

  let panel: ReactNode = null;
  if (pane === 'variables') panel = <VariablesPanel ctx={ctx} openSchemas={() => setPane('schemas')} />;
  else if (pane === 'schemas') panel = <SchemasPanel ctx={ctx} />;
  else if (pane === 'problems')
    panel = (
      <Panel title={ready ? 'Ready for calls' : 'What to fix'} icon={ready ? <CheckCircle size={18} weight="fill" /> : <WarningCircle size={18} weight="fill" />} color={ready ? '#0fa968' : '#e11d48'} close={ctx.close}>
        {ready ? (
          <p className="text-[13px] text-muted">Nothing to fix. Use it for calls and it runs on the next call.</p>
        ) : (
          <ul className="grid gap-1">
            {problems.map((p, i) => (
              <li key={i}>
                <button
                  type="button"
                  onClick={() => {
                    if (p.variables) setPane('variables');
                    else if (p.schemas) setPane('schemas');
                    else if (p.node) {
                      setSelected(p.job == null ? { node: p.node } : { node: p.node, job: p.job });
                      setPane(null);
                    }
                  }}
                  className="flex w-full items-center gap-2 rounded-xl bg-canvas-soft p-2.5 text-left text-[13px] text-ink-2 hover:bg-surface-2"
                >
                  <WarningCircle size={16} weight="fill" className="shrink-0 text-error" />
                  <span className="flex-1">{p.text}</span>
                  <CaretRight size={12} className="text-muted" />
                </button>
              </li>
            ))}
          </ul>
        )}
      </Panel>
    );
  else if (pane === 'settings') panel = <SettingsPanel def={def} locked={locked} change={change} close={ctx.close} onRename={onRename} onDelete={onDelete} />;
  else if (selected?.job != null && flowState(selected.node, def)?.work?.[selected.job]) panel = <JobForm key={flowPickedId(selected)!} s={flowState(selected.node, def)} index={selected.job} ctx={ctx} removeJob={removeJob} />;
  else if (selected?.node && flowState(selected.node, def)) {
    const s = flowState(selected.node, def);
    const Form = formFor(s);
    panel = <Form key={selected.node} s={s} ctx={ctx} remove={removeNode} />;
  }

  const addFrom = adding?.from ? flowState(adding.from, def) : null;
  const addKinds: (Kind | 'job')[] = !addFrom ? ['node', 'branch', 'fork', 'gather', 'ai', 'func', ...(def.forks.length ? (['job'] as const) : [])] : flowKind(addFrom) === 'fork' ? ['job', ...(addFrom.gather ? [] : (['gather'] as const))] : ['node', 'branch', 'fork', 'gather', 'ai', 'func'];
  const box = stage.current?.getBoundingClientRect();
  const tall = addKinds.length * 58 + 14;
  const menu = adding && !locked && box && (
    <div
      role="menu"
      aria-label="Add to the flow"
      onMouseEnter={stayAdd}
      onMouseLeave={leaveAdd}
      className="fcard flex-col items-stretch gap-0.5 p-1.5"
      style={{ zIndex: 8, width: 260, left: Math.max(8, Math.min(adding.x - box.left, box.width - 268)), ...(adding.above ? { bottom: box.bottom - adding.y } : { top: Math.max(8, Math.min(adding.y - box.top, box.height - tall - 8)) }) }}
    >
      {addKinds.map((k) => {
        const about = k === 'job' ? FLOW_JOB : FLOW_KINDS[k];
        return (
          <button key={k} type="button" role="menuitem" onClick={() => addElement(k, adding.at, adding.from)} className="flex items-center gap-2.5 rounded-lg p-2 text-left hover:bg-surface-2 focus-visible:bg-surface-2">
            <i className={cn('grid size-[34px] flex-none place-items-center text-white not-italic', k === 'branch' ? 'rotate-45 scale-[0.82] rounded-lg' : k === 'fork' || k === 'gather' ? 'rounded-[10px]' : 'rounded-full')} style={{ background: about.color }}>
              <span className={k === 'branch' ? '-rotate-45' : undefined}>
                <Glyph name={about.icon} size={17} />
              </span>
            </i>
            <span>
              <b className="block text-[13px] font-medium text-ink">{about.add}</b>
              <small className="block text-xs text-muted">{about.about}</small>
            </span>
          </button>
        );
      })}
    </div>
  );

  const tool = (icon: ReactNode, label: string, onClick: () => void, disabled?: boolean) => (
    <button type="button" aria-label={label} title={label} onClick={onClick} disabled={disabled} className="grid size-8 place-items-center rounded-full text-muted hover:bg-surface-2 hover:text-ink disabled:opacity-40">
      {icon}
    </button>
  );
  const chip = (on: boolean, onClick: () => void, children: ReactNode, tone?: 'ok' | 'bad') => (
    <button
      type="button"
      onClick={onClick}
      aria-pressed={on}
      className={cn(
        'inline-flex h-8 items-center gap-1.5 whitespace-nowrap rounded-full border px-3 text-[12.5px] font-medium',
        tone === 'ok' ? 'border-[color-mix(in_srgb,var(--success)_40%,var(--hairline))] text-success' : tone === 'bad' ? 'border-[color-mix(in_srgb,var(--error)_40%,var(--hairline))] text-error' : 'border-hairline-strong text-ink-2',
        on ? 'bg-surface-2' : 'hover:bg-surface-2',
      )}
    >
      {children}
    </button>
  );

  return (
    <div ref={stage} className={cn('vflow overflow-hidden rounded-[var(--radius)] border border-hairline', locked && 'locked', zoom < FLOW_FAR && 'far')} style={{ '--z': Math.max(1, 12 / (16 * zoom)) } as React.CSSProperties}>
      <ReactFlow
        nodes={liveNodes}
        edges={edges}
        nodeTypes={nodeTypes as any}
        edgeTypes={edgeTypes as any}
        onNodesChange={onNodesChange}
        nodesDraggable={!locked}
        nodesConnectable={!locked}
        snapToGrid
        snapGrid={[10, 10]}
        minZoom={0.1}
        maxZoom={1.5}
        fitView
        fitViewOptions={{ padding: 0.24, maxZoom: 1 }}
        proOptions={{ hideAttribution: true }}
        deleteKeyCode={locked ? null : ['Backspace', 'Delete']}
        connectionRadius={90}
        connectOnClick={false}
        connectionLineComponent={useMemo(() => linkPreview(() => defRef.current), [])}
        isValidConnection={(c) => {
          const s = flowState(c.source, defRef.current);
          const t = flowState(c.target, defRef.current);
          return !!s && !!t && flowCanLink(s, t, defRef.current);
        }}
        onNodeClick={(_, n) => {
          setSelected(flowPicked(n.id));
          setPane(null);
          setAdding(null);
        }}
        onEdgeClick={(_, e) => {
          setSelected(flowPicked(e.source));
          setPane(null);
        }}
        onPaneClick={() => {
          setSelected(null);
          setPane(null);
          setAdding(null);
        }}
        onNodeDragStop={(_, n) => {
          const sel = flowPicked(n.id);
          const p = [Math.round(n.position.x), Math.round(n.position.y)];
          const s0 = flowState(sel.node, defRef.current);
          const it0 = sel.job == null ? s0 : s0?.work[sel.job];
          if (!it0 || String(it0.position) === String(p)) return;
          change((d) => {
            const s = flowState(sel.node, d);
            const it = sel.job == null ? s : s?.work[sel.job];
            if (it && String(it.position) !== String(p)) it.position = p;
          });
        }}
        onConnect={(c) => addTransition(c.source, c.target)}
        onConnectStart={() => {
          linking.current = true;
          stayAdd();
          setAdding((a) => (a?.hover ? null : a));
        }}
        onConnectEnd={(e, st: any) => {
          linking.current = false;
          const pt = 'changedTouches' in e ? e.changedTouches[0] : (e as globalThis.MouseEvent);
          if (st.toNode && !st.isValid && st.fromNode) return addTransition(st.fromNode.id, st.toNode.id); // it says why not
          if (st.isValid || !st.fromNode || st.toNode) return;
          setAdding({ x: pt.clientX, y: pt.clientY, at: api.screenToFlowPosition({ x: pt.clientX - 95, y: pt.clientY - 62 }), from: st.fromNode.id });
        }}
        // Only what the panel shows is deleted: React Flow's own selection can lag a click behind.
        onBeforeDelete={async () => {
          const sel = selectedRef.current;
          if (sel?.job != null) removeJob(sel.node, sel.job);
          else if (sel?.node) removeNode(sel.node);
          return false;
        }}
      />
      <div className="fcard left-3 top-3 max-w-[calc(100%-24px)] py-1 pl-1 pr-1 text-sm font-medium">
        {tool(<ArrowLeft size={16} />, 'All flows', onBack)}
        <span className="text-accent">{locked ? <LockSimple size={18} /> : <FlowArrow size={18} />}</span>
        <b className="mr-1 max-w-[180px] truncate font-medium sm:max-w-[240px]">{def.name}</b>
        {tool(<SlidersHorizontal size={16} />, 'Flow settings', () => openPane('settings'))}
      </div>
      <div className="fcard right-3 top-16 flex-wrap justify-end sm:top-3">
        {chip(
          pane === 'variables',
          () => openPane('variables'),
          <>
            <BracketsCurly size={14} />
            Variables{def.variables.length > 0 && <i className="not-italic text-muted">{def.variables.length}</i>}
          </>,
        )}
        {chip(
          pane === 'schemas',
          () => openPane('schemas'),
          <>
            <TreeStructure size={14} />
            Schemas{(def.schemas || []).length > 0 && <i className="not-italic text-muted">{def.schemas.length}</i>}
          </>,
        )}
        {locked
          ? chip(
              false,
              onDuplicate,
              <>
                <Copy size={14} />
                Duplicate to edit
              </>,
            )
          : chip(
              pane === 'problems',
              () => openPane('problems'),
              <>
                {ready ? <CheckCircle size={14} weight="fill" /> : <WarningCircle size={14} weight="fill" />}
                {ready ? 'Ready' : `${problems.length} to fix`}
              </>,
              ready ? 'ok' : 'bad',
            )}
        {ready && <UseButton inUse={inUse} saved={saved} onUse={onUse} />}
      </div>
      <div className="fcard bottom-3 left-1/2 max-w-[calc(100%-16px)] -translate-x-1/2 overflow-x-auto p-1" role="toolbar" aria-label="Flow">
        {(!locked || dirty) && (
          <Button size="sm" variant="ink" icon={<FloppyDisk size={14} />} disabled={!dirty} loading={saving} onClick={onSave}>
            {saving ? 'Saving…' : 'Save'}
          </Button>
        )}
        {dirty && (
          <Button size="sm" variant="ghost" onClick={onDiscard}>
            Discard
          </Button>
        )}
        {!locked && (
          <>
            <span className="fdivide" />
            {tool(<ArrowCounterClockwise size={16} />, 'Undo', () => step('back', 'forward'), !history.current.back.length)}
            {tool(<ArrowClockwise size={16} />, 'Redo', () => step('forward', 'back'), !history.current.forward.length)}
            <span className="fdivide" />
            {tool(<MagicWand size={16} />, 'Tidy up', () => {
              change((d) => flowTidy(d));
              setTimeout(fit, 40);
            })}
          </>
        )}
        {tool(<MagnifyingGlassMinus size={16} />, 'Zoom out', () => api.zoomOut({ duration: 160 }))}
        {tool(<MagnifyingGlassPlus size={16} />, 'Zoom in', () => api.zoomIn({ duration: 160 }))}
        {tool(<CornersOut size={16} />, 'Fit to screen', fit)}
        {!locked && (
          <>
            <span className="fdivide" />
            <button
              type="button"
              aria-label="Add to the flow"
              title="Add to the flow"
              aria-expanded={!!adding}
              className="grid size-8 place-items-center rounded-full bg-ink-2 text-canvas hover:bg-ink"
              onClick={(e) => {
                const b = stage.current!.getBoundingClientRect();
                const r = e.currentTarget.getBoundingClientRect();
                const at = api.screenToFlowPosition({ x: b.left + b.width / 2 - 95, y: b.top + b.height / 2 - 80 });
                while (api.getNodes().some((n) => Math.abs(n.position.x - at.x) < 200 && Math.abs(n.position.y - at.y) < 190)) {
                  at.x += 60;
                  at.y += 60;
                }
                setAdding((x) => (x ? null : { x: r.left + r.width / 2 - 110, y: r.top - 8, above: true, at }));
              }}
            >
              <Plus size={16} weight="bold" />
            </button>
          </>
        )}
      </div>
      {panel}
      {menu}
    </div>
  );
}

/** Use a flow for calls: only one that is saved and ready can be. */
export function UseButton({ inUse, saved, onUse, problems = 0 }: { inUse: boolean; saved: boolean; onUse: () => void; problems?: number }) {
  if (problems)
    return (
      <span className="inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-[12.5px] font-medium text-error">
        <WarningCircle size={14} weight="fill" />
        {`${problems} to fix`}
      </span>
    );
  if (inUse)
    return (
      <span className="inline-flex h-8 items-center gap-1.5 rounded-full bg-[color-mix(in_srgb,var(--success)_12%,var(--surface))] px-3 text-[12.5px] font-medium text-success">
        <CheckCircle size={14} weight="fill" />
        In use
      </span>
    );
  return (
    <button type="button" disabled={!saved} title={saved ? 'Calls follow this flow' : 'Save it first'} onClick={onUse} className="inline-flex h-8 items-center gap-1.5 rounded-full border border-hairline-strong px-3 text-[12.5px] font-medium text-ink-2 hover:bg-surface-2 disabled:opacity-50">
      <PhoneCall size={14} />
      Use for calls
    </button>
  );
}

function SettingsPanel({ def, locked, change, close, onRename, onDelete }: { def: FlowDef; locked: boolean; change: (fn: (d: FlowDef) => void) => void; close: () => void; onRename: (to: string) => boolean; onDelete: () => void }) {
  const [name, setName] = useState(def.name);
  useEffect(() => setName(def.name), [def.name]);
  return (
    <Panel
      title="Flow settings"
      icon={<SlidersHorizontal size={18} />}
      color="#6d28d9"
      close={close}
      locked={locked}
      footer={
        !locked && (
          <Button size="sm" variant="ghost" className="mr-auto text-error" icon={<Trash size={14} />} onClick={onDelete}>
            Delete flow
          </Button>
        )
      }
    >
      {locked && <Note icon={<LockSimple size={14} />}>This example is built in, so it can’t be changed or deleted. Duplicate it to make your own.</Note>}
      {!locked && (
        <FField label="Name">
          <Input
            maxLength={60}
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()}
            onBlur={() => {
              const to = name.trim();
              if (!to || to === def.name) return setName(def.name);
              if (!onRename(to)) {
                setName(def.name);
                connection.notify('Another flow has that name');
              }
            }}
          />
        </FField>
      )}
      <FField label="Turns allowed in the whole call" help="0 means no limit. When they run out, the call goes to Call failed.">
        <Input type="number" min={0} value={def.call_turn_budget} onChange={(e) => change((d) => (d.call_turn_budget = Math.max(0, +e.target.value || 0)))} />
      </FField>
    </Panel>
  );
}
