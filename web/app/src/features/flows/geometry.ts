// How a flow is drawn: discs joined by chains of dots that bow apart when two
// elements are linked both ways (classic flowLink, flowDots, flowHidden).

import { FLOW, type Link, type XY } from './model';

const rgb = (hex: string) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
/** `a` mixed towards `b` by `t` (hex colours in, rgb() out). */
export const mix = (a: string, b: string, t: number) => {
  const x = rgb(a);
  const y = rgb(b);
  return `rgb(${x.map((v, i) => Math.round(v + (y[i] - v) * t)).join(',')})`;
};

export interface LinkShape {
  c: XY;
  out: number;
  into: number;
  from: XY;
  to: XY;
}

/** A link between two disc centres: where it leaves and arrives, and at what angle. */
export function linkShape(a: XY, b: XY, bend: number): LinkShape {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len = Math.hypot(dx, dy) || 1;
  const c = { x: (a.x + b.x) / 2 - (dy / len) * bend, y: (a.y + b.y) / 2 + (dx / len) * bend };
  const out = Math.atan2(c.y - a.y, c.x - a.x);
  const into = Math.atan2(c.y - b.y, c.x - b.x);
  return { c, out, into, from: { x: a.x + Math.cos(out) * FLOW.reach, y: a.y + Math.sin(out) * FLOW.reach }, to: { x: b.x + Math.cos(into) * FLOW.reach, y: b.y + Math.sin(into) * FLOW.reach } };
}

/** A node's disc centre (React Flow's internal node). */
export const centre = (n: { internals: { positionAbsolute: XY } }): XY => ({ x: n.internals.positionAbsolute.x + FLOW.cx, y: n.internals.positionAbsolute.y + FLOW.cy });

/** The circles hidden behind a disc: one at the angle (degrees) of each of its links, as JSON (a stable store selector value). */
export function hiddenAngles(lookup: Map<string, any>, id: string, links: Link[]): string {
  const out: number[] = [];
  if (!lookup.get(id)) return '[]';
  for (const k of links) {
    if (k.from !== id && k.to !== id) continue;
    const a = lookup.get(k.from);
    const b = lookup.get(k.to);
    if (!a || !b) continue;
    const l = linkShape(centre(a), centre(b), k.bend);
    out.push(Math.round(((k.from === id ? l.out : l.into) * 180) / Math.PI));
  }
  return JSON.stringify(out);
}

const curve = (a: XY, c: XY, b: XY) => (t: number) => ({ x: (1 - t) ** 2 * a.x + 2 * (1 - t) * t * c.x + t ** 2 * b.x, y: (1 - t) ** 2 * a.y + 2 * (1 - t) * t * c.y + t ** 2 * b.y });

/** A chain of evenly spaced dots along a curve, the colour running from one end to the other. */
export function dots(from: XY, c: XY, to: XY, colorFrom: string, colorTo: string) {
  const q = curve(from, c, to);
  const samples = Array.from({ length: 121 }, (_, i) => q(i / 120));
  let len = 0;
  const at = [0];
  for (let i = 1; i < samples.length; i++) {
    len += Math.hypot(samples[i].x - samples[i - 1].x, samples[i].y - samples[i - 1].y);
    at.push(len);
  }
  const n = Math.max(1, Math.round(len / 18));
  const out: { x: number; y: number; fill: string }[] = [];
  for (let k = 0; k <= n; k++) {
    const want = (k / n) * len;
    const i = Math.max(1, at.findIndex((v) => v >= want - 1e-6));
    const f = (want - at[i - 1]) / (at[i] - at[i - 1] || 1);
    const a0 = samples[i - 1];
    const b0 = samples[i];
    out.push({ x: a0.x + (b0.x - a0.x) * f, y: a0.y + (b0.y - a0.y) * f, fill: mix(colorFrom, colorTo, k / n) });
  }
  return out;
}

/** Hovered, the dots run from where the link starts to where it ends. */
export const flowingStyle = (i: number, n: number) => ({ animationDelay: `${i * 45}ms`, animationDuration: `${Math.max(900, n * 45)}ms` });
