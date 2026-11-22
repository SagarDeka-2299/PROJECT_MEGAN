import { Waveform } from '@phosphor-icons/react';
import { useEffect, useRef } from 'react';
import { Card, CardBody, CardHeader } from '../../components/ui';
import { useConnection } from '../../lib/connection';
import { dbfs } from '../../features/audio/dsp';
import { color, fitCanvas, onThemeChange } from '../../features/timeline/theme';
import { HISTORY, liveStore } from './liveStore';

/** One voice's level history as rounded bars, newest right (older ones fainter). */
export function drawWave(canvas: HTMLCanvasElement, data: Float32Array, at: number, hue: string) {
  const fit = fitCanvas(canvas);
  if (!fit) return;
  const { g, w, h } = fit;
  const n = Math.max(1, Math.min(HISTORY, Math.floor(w / 4)));
  const bw = w / n;
  const mid = h / 2;
  g.fillStyle = color(hue);
  for (let i = 0; i < n; i++) {
    const idx = (((at - n + i) % HISTORY) + HISTORY) % HISTORY;
    const v = Math.min(1, Math.sqrt((data[idx] || 0) / 0.2));
    const bh = Math.max(2, v * (h - 6));
    g.globalAlpha = 0.25 + 0.75 * (i / n);
    g.beginPath();
    if (typeof g.roundRect === 'function') g.roundRect(i * bw + bw * 0.2, mid - bh / 2, bw * 0.6, bh, Math.min(bw * 0.3, 2));
    else g.rect(i * bw + bw * 0.2, mid - bh / 2, bw * 0.6, bh);
    g.fill();
  }
  g.globalAlpha = 1;
}

/** The caller's and VESPER's voices as live waveforms, with their levels. */
export function VoicesCard() {
  const active = useConnection((s) => s.call.active);
  const you = useRef<HTMLCanvasElement>(null);
  const ves = useRef<HTMLCanvasElement>(null);
  const youState = useRef<HTMLSpanElement>(null);
  const vesState = useRef<HTMLSpanElement>(null);
  const youMeter = useRef<HTMLSpanElement>(null);
  const vesMeter = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    let raf = 0;
    let dirty = true;
    const off = onThemeChange(() => (dirty = true));
    const frame = () => {
      raf = requestAnimationFrame(frame);
      if (document.hidden || (!active && !dirty)) return;
      dirty = false;
      const L = liveStore.level;
      const H = liveStore.hist;
      if (you.current) drawWave(you.current, H.you, H.at, '--voice-user');
      if (ves.current) drawWave(ves.current, H.ves, H.at, '--voice-agent');
      const playing = active && performance.now() - L.vesAt < 250 && L.ves > 0.002;
      const speaking = active && L.youSpeaking;
      set(youState.current, speaking ? 'speaking' : 'quiet');
      set(vesState.current, playing ? 'speaking' : 'quiet');
      meter(youMeter.current, active ? L.you : 0);
      meter(vesMeter.current, active && playing ? L.ves : 0);
    };
    raf = requestAnimationFrame(frame);
    return () => {
      cancelAnimationFrame(raf);
      off();
    };
  }, [active]);

  const row = (label: string, hue: string, canvas: React.RefObject<HTMLCanvasElement | null>, state: React.RefObject<HTMLSpanElement | null>, m: React.RefObject<HTMLSpanElement | null>) => (
    <div className="grid grid-cols-[72px_minmax(0,1fr)] items-center gap-3">
      <div className="min-w-0">
        <div className="text-[13px] font-semibold" style={{ color: `var(${hue})` }}>
          {label}
        </div>
        <span ref={state} className="text-xs text-muted">
          quiet
        </span>
        <div className="mt-1 h-1 overflow-hidden rounded-full bg-surface-2" role="meter" aria-label={`${label} level`} aria-valuemin={-60} aria-valuemax={0}>
          <span ref={m} className="block h-full w-0 rounded-full" style={{ background: `var(${hue})` }} />
        </div>
      </div>
      <canvas ref={canvas} className="block h-14 w-full" aria-label={`${label}'s voice, the last seconds`} role="img" />
    </div>
  );
  return (
    <Card>
      <CardHeader icon={<Waveform size={16} />} title="Voices" subtitle="The last seconds, on the pipeline’s time axis" />
      <CardBody className="grid gap-3">
        {row('Caller', '--voice-user', you, youState, youMeter)}
        {row('VESPER', '--voice-agent', ves, vesState, vesMeter)}
      </CardBody>
    </Card>
  );
}

function set(el: HTMLElement | null, text: string) {
  if (el && el.textContent !== text) el.textContent = text;
}

function meter(el: HTMLElement | null, level: number) {
  if (!el) return;
  const pct = Math.round(((dbfs(level) + 60) / 60) * 100);
  const w = `${pct}%`;
  if (el.style.width !== w) el.style.width = w;
  el.parentElement?.setAttribute('aria-valuenow', String(Math.round(dbfs(level))));
}
