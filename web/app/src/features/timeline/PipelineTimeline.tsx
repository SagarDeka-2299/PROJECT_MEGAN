import { ArrowsOutLineHorizontal, MagnifyingGlassMinus, MagnifyingGlassPlus } from '@phosphor-icons/react';
import { useEffect, useRef, useState } from 'react';
import { IconButton } from '../../components/ui';
import { AXIS_PX, drawTimeline, pieceAt, SYM_WORD, type DrawResult } from './draw';
import { causeDelay, clampZoom, fmtMs, follow, isMark, liveWindowMs, ROW_INDEX, ROWS, zoomTo, type Piece, type Span, type TimelineModel, type ZoomState } from './model';
import { color, fitCanvas, onThemeChange } from './theme';

export interface PipelineTimelineProps {
  /** The timeline to draw, read every frame (live: mutated as events come). */
  model: () => TimelineModel | null;
  mode: 'live' | 'past';
  /** Live: the call's clock now (ms). */
  now?: () => number;
  /** Live: a call is running (the view scrolls with time); between calls it stands still. */
  running?: boolean;
  /** Saved: the call's length (ms). */
  end?: number;
  /** Saved: where playback is (ms), or null. */
  playhead?: () => number | null;
  /** Saved: playback is running (the view follows it). */
  playing?: () => boolean;
  /** Saved: a click on the timeline jumps there. */
  onSeek?: (ms: number) => void;
  /** Saved: when VESPER was heard, from the recording (replaces the Playback row). */
  heard?: Span[] | null;
  /** Bump to redraw a timeline that changed. */
  version?: number;
  /** Total height in px (rows + axis). */
  height?: number;
  className?: string;
}

interface Tip {
  piece: Piece;
  /** Pointer position within the canvas box. */
  x: number;
  y: number;
  box: { x0: number; x1: number; y0: number; y1: number };
}

/**
 * The pipeline profile: a lane per module (its name and what it is doing),
 * the bars and marks on one time axis, a tooltip with what caused what.
 * Live it scrolls with the call; a saved call zooms (ctrl/⌘ + wheel, the
 * buttons, + / −), pans (drag, shift + wheel, arrow keys) and seeks (click).
 */
export function PipelineTimeline(props: PipelineTimelineProps) {
  const { mode, height = 13 * 26 + AXIS_PX, className } = props;
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const laneRefs = useRef<(HTMLDivElement | null)[]>([]);
  const stateRefs = useRef<(HTMLSpanElement | null)[]>([]);
  const propsRef = useRef(props);
  propsRef.current = props;
  const dirty = useRef(true);
  const drawn = useRef<DrawResult | null>(null);
  const hover = useRef<Piece | null>(null);
  const zoom = useRef<ZoomState>({ z: 1, from: 0 });
  const frozen = useRef<number | null>(null);
  const drag = useRef<{ x: number; from: number; moved: boolean; id: number } | null>(null);
  const [tip, setTip] = useState<Tip | null>(null);
  const [zoomLabel, setZoomLabel] = useState('1×');

  // A new call (or a changed one) redraws.
  useEffect(() => {
    dirty.current = true;
  }, [props.version, props.heard, props.end, props.running]);
  // A different saved call starts zoomed out.
  useEffect(() => {
    zoom.current = { z: 1, from: 0 };
    setZoomLabel('1×');
  }, [props.end]);

  useEffect(() => {
    const c = canvasRef.current;
    if (!c) return;
    let raf = 0;
    const endOf = () => {
      const p = propsRef.current;
      return Math.max(1000, p.end ?? p.model()?.end ?? 1000);
    };
    const draw = () => {
      const p = propsRef.current;
      const fit = fitCanvas(c);
      if (!fit) return;
      const { g, w, h } = fit;
      const model = p.model();
      if (!model) {
        drawn.current = null;
        g.strokeStyle = color('--hairline');
        const rh = (h - AXIS_PX) / ROWS.length;
        for (let i = 1; i <= ROWS.length; i++) {
          g.beginPath();
          g.moveTo(0, Math.round(i * rh) + 0.5);
          g.lineTo(w, Math.round(i * rh) + 0.5);
          g.stroke();
        }
        labels({}, true);
        return;
      }
      let t0: number;
      let t1: number;
      let play: number | null = null;
      if (p.mode === 'past') {
        const end = endOf();
        play = p.playhead?.() ?? null;
        if (play !== null && p.playing?.()) zoom.current = follow(zoom.current, play, end);
        zoom.current = clampZoom(zoom.current, end);
        t0 = zoom.current.from;
        t1 = t0 + end / zoom.current.z;
      } else {
        if (p.running) frozen.current = p.now?.() ?? model.now;
        t1 = frozen.current ?? model.now;
        t0 = t1 - liveWindowMs(w);
        if (p.running) model.expire(t1, t0 - 60_000);
      }
      drawn.current = drawTimeline(g, w, h, { model, t0, t1, play, hover: hover.current, heard: p.heard, live: p.mode === 'live' });
      labels(drawn.current.active, p.mode === 'past');
    };
    const labels = (active: DrawResult['active'], past: boolean) => {
      ROWS.forEach((r, i) => {
        const a = active[r.id];
        const lane = laneRefs.current[i];
        const st = stateRefs.current[i];
        if (lane) {
          const bg = a ? `color-mix(in srgb, var(${a.kind === 'ok' ? '--success' : a.kind === 'bad' ? '--error' : a.kind === 'warn' ? '--warn' : r.hue}) 18%, transparent)` : '';
          if (lane.style.background !== bg) lane.style.background = bg;
          lane.dataset.on = a ? 'true' : 'false';
        }
        const text = a ? a.label : past ? '' : 'idle';
        if (st && st.textContent !== text) {
          st.textContent = text;
          st.title = text;
        }
      });
    };
    const frame = () => {
      raf = requestAnimationFrame(frame);
      const p = propsRef.current;
      const continuous = p.mode === 'live' ? !!p.running : !!p.playing?.();
      if (!continuous && !dirty.current) return;
      if (typeof document !== 'undefined' && document.hidden) return;
      dirty.current = false;
      draw();
    };
    raf = requestAnimationFrame(frame);
    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(() => (dirty.current = true)) : null;
    ro?.observe(c);
    const off = onThemeChange(() => (dirty.current = true));
    // Zoom and pan with the wheel (saved calls only); not passive, to keep the page still.
    const wheel = (e: WheelEvent) => {
      const p = propsRef.current;
      if (p.mode !== 'past' || !drawn.current) return;
      const r = c.getBoundingClientRect();
      const f = (e.clientX - r.left) / r.width;
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        setZoom(zoom.current.z * Math.exp(-e.deltaY * 0.01), f);
      } else if (Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.shiftKey) {
        e.preventDefault();
        zoom.current = clampZoom({ ...zoom.current, from: zoom.current.from + ((e.deltaX || e.deltaY) / r.width) * drawn.current.span }, endOf());
        dirty.current = true;
      }
    };
    c.addEventListener('wheel', wheel, { passive: false });
    return () => {
      cancelAnimationFrame(raf);
      ro?.disconnect();
      off();
      c.removeEventListener('wheel', wheel);
    };
    // The loop reads the latest props through propsRef.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const endOf = () => Math.max(1000, props.end ?? props.model()?.end ?? 1000);
  const setZoom = (z: number, atFrac = 0.5) => {
    zoom.current = zoomTo(zoom.current, z, endOf(), atFrac);
    const v = zoom.current.z;
    setZoomLabel(`${v < 10 ? v.toFixed(1).replace(/\.0$/, '') : Math.round(v)}×`);
    dirty.current = true;
  };

  const local = (e: { clientX: number; clientY: number }) => {
    const r = canvasRef.current!.getBoundingClientRect();
    return { px: e.clientX - r.left, py: e.clientY - r.top, w: r.width };
  };

  const onPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const d = drag.current;
    if (d && d.id === e.pointerId) {
      if (Math.abs(e.clientX - d.x) > 3) d.moved = true;
      if (d.moved && drawn.current) {
        zoom.current = clampZoom({ ...zoom.current, from: d.from - ((e.clientX - d.x) / drawn.current.w) * drawn.current.span }, endOf());
        dirty.current = true;
        if (tip) setTip(null);
        hover.current = null;
        return;
      }
    }
    if (e.pointerType === 'touch') return;
    const { px, py } = local(e);
    const hit = pieceAt(drawn.current, px, py);
    if ((hit?.piece ?? null) !== hover.current) {
      hover.current = hit?.piece ?? null;
      dirty.current = true;
    }
    setTip(hit ? { piece: hit.piece, x: px, y: py, box: { x0: hit.x0, x1: hit.x1, y0: hit.y0, y1: hit.y1 } } : null);
  };
  const onPointerLeave = () => {
    hover.current = null;
    dirty.current = true;
    setTip(null);
  };
  const onPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (mode !== 'past') return;
    drag.current = { x: e.clientX, from: zoom.current.from, moved: false, id: e.pointerId };
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };
  const onPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const d = drag.current;
    drag.current = null;
    if (!d || d.moved || !drawn.current || mode !== 'past') return;
    const { px, w } = local(e);
    props.onSeek?.(drawn.current.t0 + (px / w) * drawn.current.span);
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (mode !== 'past' || !drawn.current) return;
    const span = drawn.current.span;
    if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      e.preventDefault();
      zoom.current = clampZoom({ ...zoom.current, from: zoom.current.from + (e.key === 'ArrowLeft' ? -0.15 : 0.15) * span }, endOf());
      dirty.current = true;
    } else if (e.key === '+' || e.key === '=') {
      e.preventDefault();
      setZoom(zoom.current.z * 2);
    } else if (e.key === '-' || e.key === '_') {
      e.preventDefault();
      setZoom(zoom.current.z / 2);
    } else if (e.key === '0' || e.key === 'Home') {
      e.preventDefault();
      setZoom(1);
    }
  };

  return (
    <div className={className}>
      {mode === 'past' && (
        <div className="mb-2 flex items-center justify-end gap-1" role="group" aria-label="Zoom the timeline">
          <span className="mr-auto hidden text-xs text-muted sm:inline">Drag to move · ctrl + wheel to zoom · click to jump</span>
          <IconButton size="sm" label="Zoom out" icon={<MagnifyingGlassMinus size={16} />} onClick={() => setZoom(zoom.current.z / 2)} />
          <span className="w-10 text-center font-mono text-xs text-muted tabular" aria-live="polite">
            {zoomLabel}
          </span>
          <IconButton size="sm" label="Zoom in" icon={<MagnifyingGlassPlus size={16} />} onClick={() => setZoom(zoom.current.z * 2)} />
          <IconButton size="sm" label="Show the whole call" icon={<ArrowsOutLineHorizontal size={16} />} onClick={() => setZoom(1)} />
        </div>
      )}
      <div className="relative grid grid-cols-[96px_minmax(0,1fr)] grid-rows-[minmax(0,1fr)] sm:grid-cols-[132px_minmax(0,1fr)]" style={{ height }}>
        <div className="grid min-w-0" style={{ gridTemplateRows: `repeat(${ROWS.length}, minmax(0, 1fr)) ${AXIS_PX}px` }}>
          {ROWS.map((r, i) => (
            <div key={r.id} ref={(el) => void (laneRefs.current[i] = el)} title={r.about} className="mr-1.5 flex min-w-0 flex-col justify-center rounded-md px-1.5 transition-colors duration-150">
              <span className="flex items-center gap-1.5 truncate text-[11.5px] font-medium leading-tight text-ink-2">
                <span className="size-1.5 shrink-0 rounded-full" style={{ background: `var(${r.hue})` }} aria-hidden />
                {r.name}
              </span>
              <span ref={(el) => void (stateRefs.current[i] = el)} className="hidden truncate text-[10.5px] leading-tight text-muted sm:block" />
            </div>
          ))}
        </div>
        <div className="relative min-w-0">
          <canvas
            ref={canvasRef}
            className={mode === 'past' ? 'block size-full cursor-crosshair touch-pan-y' : 'block size-full'}
            role="img"
            aria-label={mode === 'past' ? 'Pipeline timeline of the call. Arrow keys move, plus and minus zoom, 0 shows the whole call.' : 'Pipeline timeline of the live call'}
            tabIndex={mode === 'past' ? 0 : undefined}
            onKeyDown={onKeyDown}
            onPointerMove={onPointerMove}
            onPointerLeave={onPointerLeave}
            onPointerDown={onPointerDown}
            onPointerUp={onPointerUp}
          />
          {tip && <TipBox tip={tip} />}
        </div>
      </div>
    </div>
  );
}

function TipBox({ tip }: { tip: Tip }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const p = tip.piece;
  const row = ROWS[ROW_INDEX[p.row]];
  const cause = p.cause;
  useEffect(() => {
    const el = ref.current;
    const parent = el?.parentElement;
    if (!el || !parent) return;
    const W = parent.clientWidth;
    const H = parent.clientHeight;
    const tw = el.offsetWidth;
    const th = el.offsetHeight;
    const left = Math.min(W - tw - 4, Math.max(4, tip.x - tw / 2));
    const above = tip.box.y0 - th - 8;
    const below = tip.box.y1 + 8;
    const top = above >= 4 ? above : below + th <= H ? below : Math.max(4, H - th - 4);
    setPos({ left, top });
  }, [tip]);
  return (
    <div ref={ref} role="tooltip" className="pointer-events-none absolute z-10 max-w-[360px] rounded-xl bg-ink-2 px-2.5 py-2 text-xs leading-snug text-canvas shadow-lg" style={pos ? { left: pos.left, top: pos.top } : { left: -9999, top: 0 }}>
      <div>
        <b className="font-semibold">{row.name}</b> · {p.label}
      </div>
      {isMark(p) ? (
        <div className="font-mono opacity-80">
          {SYM_WORD[p.sym]} at {fmtMs(p.t)}
        </div>
      ) : (
        <>
          <div className="font-mono opacity-80">
            {fmtMs(p.a)} → {p.b === null ? 'now' : fmtMs(p.b)}
            {p.b !== null && ` · ${fmtMs(p.b - p.a)}`}
          </div>
          {p.solidAt !== undefined && (
            <div className="font-mono opacity-80">
              waited {fmtMs(p.solidAt - p.a)}, then worked {p.b === null ? '…' : fmtMs(p.b - p.solidAt)}
            </div>
          )}
          {!!p.lag && <div className="font-mono opacity-80">decided {fmtMs(p.lag)} after the audio</div>}
        </>
      )}
      {cause && (
        <div className="mt-1 text-[color-mix(in_srgb,var(--accent)_55%,var(--canvas))]">
          ← caused by {ROWS[ROW_INDEX[cause.row]].name}: {cause.label} · {causeDelay(p, cause) < 1 ? 'at once' : `${fmtMs(causeDelay(p, cause))} later`}
        </div>
      )}
    </div>
  );
}
