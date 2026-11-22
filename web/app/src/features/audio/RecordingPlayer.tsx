import { Ear, EarSlash, Pause, Play } from '@phosphor-icons/react';
import { useEffect, useRef, useSyncExternalStore, type KeyboardEvent } from 'react';
import { cn, Skeleton } from '../../components/ui';
import { clock } from '../../lib/format';
import { color, fitCanvas, onThemeChange } from '../timeline/theme';
import type { RecordingPlayback } from './recording';

/**
 * The call's recording as a lane per track (mic, isolated voice, what went to
 * STT, VESPER), each with an ear to hear or silence it. Click (or arrow keys)
 * to seek; the time is bottom right.
 */
export function RecordingPlayer({ player }: { player: RecordingPlayback }) {
  useSyncExternalStore(player.subscribe, player.getVersion, player.getVersion);
  const canvas = useRef<HTMLCanvasElement>(null);
  const time = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    let hover = -1;
    const draw = () => {
      const fit = fitCanvas(c);
      if (time.current) time.current.textContent = `${clock(player.currentMs() / 1000)} / ${clock(player.duration)}`;
      if (!fit || !player.lanes.length) return;
      const { g, w, h } = fit;
      const n = player.tracks.length;
      const gap = n > 2 ? 4 : 6;
      const laneH = (h - gap * (n - 1)) / n;
      const bw = 2;
      const step = 3;
      const bars = Math.floor(w / step);
      const played = player.duration ? player.currentMs() / 1000 / player.duration : 0;
      player.tracks.forEach((t, k) => {
        const p = player.lanes[k];
        const y0 = k * (laneH + gap);
        const off = player.muted.has(t.ch);
        g.fillStyle = color(t.hue);
        for (let i = 0; i < bars; i++) {
          const f = (i + 0.5) / bars;
          // The loudest bucket under this bar.
          const a = Math.floor((i / bars) * p.length);
          const b = Math.max(a + 1, Math.floor(((i + 1) / bars) * p.length));
          let v = 0;
          for (let j = a; j < b; j++) if (p[j] > v) v = p[j];
          const bh = Math.max(1.5, v * (laneH - 2));
          g.globalAlpha = off ? (f <= played ? 0.35 : 0.2) : f <= played ? 1 : hover >= 0 && f <= hover ? 0.7 : 0.45;
          g.fillRect(i * step, y0 + (laneH - bh) / 2, bw, bh);
        }
      });
      g.globalAlpha = 1;
      g.fillStyle = color('--ink-2');
      g.fillRect(Math.round(played * w), 0, 1.5, h);
    };
    const offTick = player.onTick(draw);
    const offChange = player.subscribe(draw);
    const offTheme = onThemeChange(draw);
    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(draw) : null;
    ro?.observe(c);
    const move = (e: PointerEvent) => {
      const r = c.getBoundingClientRect();
      hover = (e.clientX - r.left) / r.width;
      draw();
    };
    const leave = () => {
      hover = -1;
      draw();
    };
    c.addEventListener('pointermove', move);
    c.addEventListener('pointerleave', leave);
    draw();
    return () => {
      offTick();
      offChange();
      offTheme();
      ro?.disconnect();
      c.removeEventListener('pointermove', move);
      c.removeEventListener('pointerleave', leave);
    };
  }, [player]);

  if (player.state === 'none') return <p className="px-1 py-2 text-sm text-muted">No recording was kept for this call.</p>;
  if (player.state === 'error') return <p className="px-1 py-2 text-sm text-muted">The recording could not be loaded.</p>;
  const ready = player.state === 'ready';
  const n = Math.max(2, player.tracks.length);
  const seekKey = (e: KeyboardEvent) => {
    if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      e.preventDefault();
      player.seek(player.currentMs() + (e.key === 'ArrowLeft' ? -5000 : 5000));
    } else if (e.key === ' ' || e.key === 'k') {
      e.preventDefault();
      player.toggle();
    }
  };
  return (
    <div className="flex items-stretch gap-3">
      <button
        type="button"
        onClick={() => player.toggle()}
        disabled={!ready}
        aria-label={player.playing ? 'Pause the call' : 'Play the call'}
        className="grid size-11 shrink-0 place-items-center self-center rounded-full bg-ink-2 text-canvas transition-[filter] duration-150 hover:brightness-110 disabled:opacity-40"
      >
        {player.playing ? <Pause size={18} weight="fill" /> : <Play size={18} weight="fill" />}
      </button>
      <div className="min-w-0 flex-1">
        <div className="flex gap-2" style={{ height: n > 2 ? 4 * 26 : 2 * 34 }}>
          <div className="flex shrink-0 flex-col justify-between" role="group" aria-label="Hear or silence each track">
            {ready
              ? player.tracks.map((t) => {
                  const on = !player.muted.has(t.ch);
                  return (
                    <button
                      key={t.ch}
                      type="button"
                      aria-pressed={on}
                      onClick={() => player.toggleTrack(t.ch)}
                      title={`${on ? 'Silence' : 'Hear'} ${t.name}`}
                      className={cn('inline-flex h-6 items-center gap-1 rounded-full px-1.5 text-[11px] font-medium transition-colors duration-150 hover:bg-surface-2', on ? 'text-ink-2' : 'text-muted-soft')}
                    >
                      <span style={{ color: on ? `var(${t.hue})` : undefined }}>{on ? <Ear size={14} weight="bold" /> : <EarSlash size={14} />}</span>
                      <span className="hidden w-[84px] truncate text-left sm:inline">{t.name}</span>
                      <span className="sr-only sm:hidden">{t.name}</span>
                    </button>
                  );
                })
              : Array.from({ length: 2 }, (_, i) => <Skeleton key={i} className="h-6 w-8 sm:w-24" />)}
          </div>
          <div className="relative min-w-0 flex-1">
            {!ready && <Skeleton className="absolute inset-0" />}
            <canvas
              ref={canvas}
              className="block size-full cursor-pointer"
              tabIndex={ready ? 0 : -1}
              role="slider"
              aria-label="Position in the recording (arrow keys move 5 s)"
              aria-valuemin={0}
              aria-valuemax={Math.round(player.duration)}
              aria-valuenow={Math.round(player.currentMs() / 1000)}
              aria-valuetext={`${clock(player.currentMs() / 1000)} of ${clock(player.duration)}`}
              onKeyDown={seekKey}
              onClick={(e) => {
                const r = e.currentTarget.getBoundingClientRect();
                player.seek(((e.clientX - r.left) / r.width) * player.duration * 1000);
              }}
            />
          </div>
        </div>
        <div className="mt-1 flex justify-end">
          <span ref={time} className="font-mono text-xs text-muted tabular">
            0:00 / {clock(player.duration)}
          </span>
        </div>
      </div>
    </div>
  );
}
