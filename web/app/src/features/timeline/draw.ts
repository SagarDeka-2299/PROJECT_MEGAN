// Drawing the pipeline timeline on a canvas (no React: called every frame).

import { isMark, ROW_INDEX, ROWS, tickLabel, tickMs, type Kind, type Mark, type Piece, type RowId, type Span, type Sym, type TimelineModel } from './model';
import { color } from './theme';

/** Height of the time axis under the rows (px). */
export const AXIS_PX = 20;

/** A piece as drawn: where it is, for hovering. */
export interface Drawn {
  piece: Piece;
  i: number;
  x0: number;
  x1: number;
  y0: number;
  y1: number;
}

export interface DrawResult {
  pieces: Drawn[];
  t0: number;
  span: number;
  w: number;
  /** What each row is doing (at the playhead, now, or hovered), for its label. */
  active: Partial<Record<RowId, Piece>>;
}

export interface DrawOptions {
  model: TimelineModel;
  t0: number;
  t1: number;
  /** The playhead (saved calls), ms. */
  play: number | null;
  /** The hovered piece. */
  hover: Piece | null;
  /** Spans that replace the Playback row's (a recording's exact "heard" runs). */
  heard?: Span[] | null;
  live: boolean;
}

export function kindColor(kind: Kind, hue: string): string {
  if (kind === 'ok') return color('--success');
  if (kind === 'bad') return color('--error');
  if (kind === 'warn') return color('--warn');
  if (kind === 'other') return color('--voice-other');
  return color(hue);
}

/** A mark's symbol, centred on (x, y), radius r. */
export function drawSym(g: CanvasRenderingContext2D, sym: Sym, x: number, y: number, r: number, fill: string) {
  const card = color('--surface');
  const ink = color('--ink');
  g.fillStyle = fill;
  g.strokeStyle = fill;
  g.lineWidth = 2;
  g.lineCap = 'round';
  // A halo in the surface colour, then (after the fill) a dark edge: the mark reads on any bar.
  const halo = () => {
    g.save();
    g.strokeStyle = card;
    g.lineWidth = 3.5;
    g.stroke();
    g.restore();
  };
  const edge = () => {
    g.save();
    g.strokeStyle = ink;
    g.globalAlpha = 0.6;
    g.lineWidth = 1;
    g.stroke();
    g.restore();
  };
  g.beginPath();
  switch (sym) {
    case 'decision':
      g.moveTo(x, y - r);
      g.lineTo(x + r, y);
      g.lineTo(x, y + r);
      g.lineTo(x - r, y);
      g.closePath();
      halo();
      g.fill();
      edge();
      break;
    case 'flush':
      g.moveTo(x, y - r * 1.25);
      g.lineTo(x, y + r * 1.25);
      g.save();
      g.strokeStyle = card;
      g.lineWidth = 4;
      g.stroke();
      g.restore();
      g.strokeStyle = color('--ink-2');
      g.lineWidth = 1.6;
      g.stroke();
      break;
    case 'end':
      g.rect(x - r * 0.8, y - r * 0.8, r * 1.6, r * 1.6);
      halo();
      g.fill();
      edge();
      break;
    case 'interrupt':
      g.moveTo(x - r, y - r);
      g.lineTo(x + r, y + r);
      g.moveTo(x + r, y - r);
      g.lineTo(x - r, y + r);
      g.save();
      g.strokeStyle = card;
      g.lineWidth = 4.5;
      g.stroke();
      g.restore();
      g.lineWidth = 2.2;
      g.stroke();
      break;
    case 'fault':
      g.arc(x, y, r, 0, 2 * Math.PI);
      halo();
      g.fill();
      g.fillStyle = card;
      g.font = `700 ${Math.round(r * 1.6)}px ${color('--sans')}`;
      g.textAlign = 'center';
      g.textBaseline = 'middle';
      g.fillText('!', x, y + 0.5);
      break;
    case 'phrase':
      g.arc(x, y, r * 0.85, 0, 2 * Math.PI);
      halo();
      g.fillStyle = card;
      g.fill();
      g.strokeStyle = fill;
      g.lineWidth = 2;
      g.stroke();
      break;
    default:
      g.arc(x, y, r * 0.9, 0, 2 * Math.PI);
      halo();
      g.fill();
      edge();
  }
}

function roundRect(g: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  g.beginPath();
  if (typeof g.roundRect === 'function') g.roundRect(x, y, w, h, r);
  else g.rect(x, y, w, h);
}

/** Draw the rows, the axis, the bars and marks, the hovered piece and its cause, and the playhead. */
export function drawTimeline(g: CanvasRenderingContext2D, w: number, h: number, o: DrawOptions): DrawResult {
  const h0 = h - AXIS_PX;
  const rh = h0 / ROWS.length;
  const { t0, t1, model } = o;
  const span = Math.max(1, t1 - t0);
  const x = (t: number) => ((t - t0) / span) * w;
  // Row lines.
  g.strokeStyle = color('--hairline');
  g.lineWidth = 1;
  for (let i = 1; i <= ROWS.length; i++) {
    const y = Math.round(i * rh) + 0.5;
    g.beginPath();
    g.moveTo(0, y);
    g.lineTo(w, y);
    g.stroke();
  }
  // The time axis: a faint line per tick, its label under the rows.
  const step = tickMs(span, w);
  g.font = `500 10.5px ${color('--mono')}`;
  g.textBaseline = 'middle';
  g.textAlign = 'center';
  for (let tc = Math.ceil(t0 / step) * step; tc <= t1; tc += step) {
    const X = Math.round(x(tc)) + 0.5;
    g.globalAlpha = 0.6;
    g.beginPath();
    g.moveTo(X, 0);
    g.lineTo(X, h0);
    g.stroke();
    g.globalAlpha = 1;
    if (tc >= 0 && X > 18 && X < w - 18) {
      g.fillStyle = color('--muted');
      g.fillText(tickLabel(tc, step), X, h0 + AXIS_PX / 2 + 1);
    }
  }
  // Each turn's end: a dashed line through every row.
  g.save();
  g.setLineDash([3, 4]);
  g.strokeStyle = color('--muted-soft');
  for (const m of model.marks) {
    if (!m.guide || m.t < t0 || m.t > t1) continue;
    const X = Math.round(x(m.t)) + 0.5;
    g.beginPath();
    g.moveTo(X, 0);
    g.lineTo(X, h0);
    g.stroke();
  }
  g.restore();

  const spans = o.heard ? model.spans.filter((s) => s.row !== 'play').concat(o.heard) : model.spans;
  const pieces: Drawn[] = [];
  const where = new Map<Piece, Drawn>();
  for (let i = 0; i < ROWS.length; i++) {
    const { id, hue } = ROWS[i];
    const top = i * rh + rh * 0.22;
    const bh = Math.max(3, rh * 0.56);
    for (const s of spans) {
      if (s.row !== id || (s.b ?? t1) < t0 || s.a > t1) continue;
      const a = Math.max(-2, x(s.a));
      const b = Math.min(w + 2, x(s.b ?? t1));
      const c = kindColor(s.kind, hue);
      const y = s.tone === 'bg' ? top + bh * 0.3 : top;
      const hh = s.tone === 'bg' ? bh * 0.4 : bh;
      const cut = s.solidAt !== undefined ? Math.min(b, Math.max(a, x(s.solidAt))) : a;
      g.fillStyle = c;
      if (cut > a) {
        g.globalAlpha = 0.32;
        roundRect(g, a, y, Math.max(2, cut - a), hh, Math.min(4, hh / 2));
        g.fill();
      }
      if (b > cut || cut === a) {
        g.globalAlpha = s.tone === 'bg' ? 0.45 : s.b === null ? 0.95 : 0.8;
        roundRect(g, cut, y, Math.max(2, b - cut), hh, Math.min(4, hh / 2));
        g.fill();
      }
      g.globalAlpha = 1;
      const d: Drawn = { piece: s, i, x0: Math.min(a, b - 3), x1: Math.max(b, a + 3), y0: y, y1: y + hh };
      pieces.push(d);
      where.set(s, d);
    }
  }
  const r = Math.max(3.5, Math.min(6.5, rh * 0.2));
  for (const m of model.marks) {
    const i = ROW_INDEX[m.row];
    const mx = x(m.t);
    const y = i * rh + rh / 2;
    if (mx < -r || mx > w + r) continue;
    drawSym(g, m.sym, mx, y, r, kindColor(m.kind, ROWS[i].hue));
    const d: Drawn = { piece: m, i, x0: mx - r - 2, x1: mx + r + 2, y0: y - r - 2, y1: y + r + 2 };
    pieces.push(d);
    where.set(m, d);
  }
  // The hovered piece, and what caused it: ringed, joined by a curve.
  const hp = o.hover ? where.get(o.hover) : undefined;
  const cause = hp?.piece.cause;
  const cp = cause ? where.get(cause) : undefined;
  if (hp) {
    g.save();
    g.strokeStyle = color('--ink');
    g.lineWidth = 1.5;
    roundRect(g, hp.x0 - 2, hp.y0 - 2, hp.x1 - hp.x0 + 4, hp.y1 - hp.y0 + 4, 5);
    g.stroke();
    if (cp) {
      g.strokeStyle = color('--accent');
      g.lineWidth = 2;
      roundRect(g, cp.x0 - 3, cp.y0 - 3, cp.x1 - cp.x0 + 6, cp.y1 - cp.y0 + 6, 6);
      g.stroke();
      // From the middle of the cause's bottom edge to the middle of the hovered piece's top edge.
      const mid = (q: Drawn) => (Math.max(0, q.x0) + Math.min(w, q.x1)) / 2;
      const fx = mid(cp);
      const fy = cp.y1 + 3;
      const tx = mid(hp);
      const ty = hp.y0 - 3;
      const k = Math.max(18, Math.abs(ty - fy) * 0.5);
      g.lineWidth = 1.6;
      g.beginPath();
      g.moveTo(fx, fy);
      g.bezierCurveTo(fx, fy + k, tx, ty - k, tx, ty);
      g.stroke();
      g.beginPath();
      g.arc(tx, ty, 2.2, 0, 2 * Math.PI);
      g.fillStyle = color('--accent');
      g.fill();
    }
    g.restore();
  }
  if (o.play !== null) {
    g.fillStyle = color('--ink-2');
    g.fillRect(Math.round(x(o.play)), 0, 1.5, h0);
  }
  // What each row is doing: at the playhead (saved), now (live), or hovered.
  const active: Partial<Record<RowId, Piece>> = {};
  const recent = o.live ? 700 : 150 * Math.max(1, span / 20000);
  for (const p of pieces) {
    const id = ROWS[p.i].id;
    const s = p.piece;
    let on: boolean;
    if (!isMark(s)) on = o.live ? s.b === null : o.play !== null && s.a <= o.play && o.play <= (s.b ?? t1);
    else on = o.live ? t1 - s.t <= recent : o.play !== null && Math.abs(s.t - o.play) <= recent;
    if (on) active[id] = s;
  }
  if (hp) active[ROWS[hp.i].id] = hp.piece;
  if (cp) active[ROWS[cp.i].id] = cp.piece;
  return { pieces, t0, span, w, active };
}

/** The piece under (px, py): a mark before a bar, the topmost bar otherwise. */
export function pieceAt(d: DrawResult | null, px: number, py: number): Drawn | null {
  if (!d) return null;
  const hit = d.pieces.filter((p) => px >= p.x0 && px <= p.x1 && py >= p.y0 && py <= p.y1);
  return hit.find((p) => isMark(p.piece)) || hit[hit.length - 1] || null;
}

export const SYM_WORD: Record<Sym, string> = { output: 'output', decision: 'decision', flush: 'flush', end: 'end of output', interrupt: 'interruption', fault: 'fault', phrase: 'filler said' };

export type { Mark, Span };
