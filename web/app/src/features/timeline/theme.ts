// Canvases draw with the theme's colours: they re-read them when the theme
// changes (the header's toggle sets data-theme; the system can switch too).

import { cssVar } from '../../lib/theme';

const listeners = new Set<() => void>();
let watching = false;

function watch() {
  if (watching || typeof document === 'undefined') return;
  watching = true;
  const fire = () => {
    for (const l of listeners) l();
  };
  if (typeof MutationObserver === 'function') new MutationObserver(fire).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
  if (typeof matchMedia === 'function') matchMedia('(prefers-color-scheme: dark)').addEventListener?.('change', fire);
}

/** Run `cb` whenever the page's colours change. */
export function onThemeChange(cb: () => void): () => void {
  watch();
  listeners.add(cb);
  return () => {
    listeners.delete(cb);
  };
}

/** A cache of CSS variables, refreshed when the theme changes. */
export function colorCache(): (name: string) => string {
  let cache = new Map<string, string>();
  onThemeChange(() => {
    cache = new Map();
  });
  return (name: string) => {
    let v = cache.get(name);
    if (v === undefined) {
      v = cssVar(name);
      cache.set(name, v);
    }
    return v;
  };
}

/** One shared cache for every canvas. */
export const color = colorCache();

/** The device pixel ratio, and a canvas sized to its box at it. Returns the 2D context (or null when it has no size). */
export function fitCanvas(c: HTMLCanvasElement): { g: CanvasRenderingContext2D; w: number; h: number } | null {
  const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
  const w = c.clientWidth;
  const h = c.clientHeight;
  if (!w || !h) return null;
  const W = Math.round(w * dpr);
  const H = Math.round(h * dpr);
  if (c.width !== W || c.height !== H) {
    c.width = W;
    c.height = H;
  }
  const g = c.getContext('2d');
  if (!g) return null;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, w, h);
  return { g, w, h };
}

/** Whether the viewer asked for less motion. */
export function reducedMotion(): boolean {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
}
