import { useCallback, useRef, useSyncExternalStore } from 'react';
import type { RecordingPlayback } from './recording';

/**
 * A value derived from the playhead (e.g. the line playing), re-rendering
 * only when it changes, not every frame. `pick` should be cheap.
 */
export function usePlayheadValue<T>(player: RecordingPlayback | null, pick: (ms: number, playing: boolean) => T): T {
  const pickRef = useRef(pick);
  pickRef.current = pick;
  const subscribe = useCallback(
    (l: () => void) => {
      if (!player) return () => {};
      const a = player.onTick(l);
      const b = player.subscribe(l);
      return () => {
        a();
        b();
      };
    },
    [player],
  );
  const get = () => pickRef.current(player ? player.currentMs() : 0, !!player?.playing);
  return useSyncExternalStore(subscribe, get, get);
}

/** The index of the last item at or before `ms` (items sorted by time), or -1. */
export function lastAtOrBefore<T>(items: T[], ms: number, time: (x: T) => number): number {
  let lo = 0;
  let hi = items.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (time(items[mid]) <= ms) {
      found = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return found;
}
