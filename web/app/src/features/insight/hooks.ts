// Small hooks the insight views share: loading data (and reloading when
// vesperd says insight changed), dark mode and reduced motion for charts,
// and running a write op with a notice.

import { useCallback, useEffect, useRef, useState, type DependencyList } from 'react';
import { connection, useConnection, useTopic } from '../../lib/connection';
import { isDark } from '../../lib/theme';

export interface Loaded<T> {
  data: T | undefined;
  error: Error | null;
  loading: boolean;
  /** Fetch again (keeps showing the last data meanwhile). */
  reload: () => void;
}

/** Load `fn()` now and whenever `deps` change; the newest answer wins. */
export function useLoad<T>(fn: () => Promise<T>, deps: DependencyList): Loaded<T> {
  const [state, setState] = useState<{ data: T | undefined; error: Error | null; loading: boolean }>({ data: undefined, error: null, loading: true });
  const [tick, setTick] = useState(0);
  const seq = useRef(0);
  const fnRef = useRef(fn);
  fnRef.current = fn;
  useEffect(() => {
    const mine = ++seq.current;
    setState((s) => ({ ...s, loading: true }));
    fnRef
      .current()
      .then((data) => {
        if (mine === seq.current) setState({ data, error: null, loading: false });
      })
      .catch((error: unknown) => {
        if (mine === seq.current) setState((s) => ({ data: s.data, error: error instanceof Error ? error : new Error(String(error)), loading: false }));
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, tick]);
  const reload = useCallback(() => setTick((t) => t + 1), []);
  return { ...state, reload };
}

/** Call `cb` (debounced) whenever a topic's value changes after mount. */
export function useOnTopic(name: string, cb: (value: any) => void, delayMs = 600) {
  const value = useTopic(name);
  const first = useRef(true);
  const cbRef = useRef(cb);
  cbRef.current = cb;
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    if (value === undefined) return;
    const t = setTimeout(() => cbRef.current(value), delayMs);
    return () => clearTimeout(t);
  }, [value, delayMs]);
}

/** Whether the page shows dark right now, following the theme toggle and the system. */
export function useIsDark(): boolean {
  const [dark, setDark] = useState(() => (typeof document === 'undefined' ? false : isDark()));
  useEffect(() => {
    const update = () => setDark(isDark());
    const mo = typeof MutationObserver === 'function' ? new MutationObserver(update) : null;
    mo?.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'class'] });
    const mq = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: dark)') : null;
    mq?.addEventListener?.('change', update);
    return () => {
      mo?.disconnect();
      mq?.removeEventListener?.('change', update);
    };
  }, []);
  return dark;
}

/** Whether the viewer asked for less motion (charts then do not animate). */
export function useReducedMotion(): boolean {
  const query = '(prefers-reduced-motion: reduce)';
  const [reduced, setReduced] = useState(() => typeof matchMedia === 'function' && matchMedia(query).matches);
  useEffect(() => {
    if (typeof matchMedia !== 'function') return;
    const mq = matchMedia(query);
    const on = () => setReduced(mq.matches);
    mq.addEventListener?.('change', on);
    return () => mq.removeEventListener?.('change', on);
  }, []);
  return reduced;
}

/** Whether this browser may change things on vesperd ([remote] control). */
export function useControl(): boolean {
  return useConnection((s) => s.control);
}

/**
 * Run a write op over the socket: `busy` names the op in flight; success and
 * failure end as a notice. Resolves with the reply (undefined on failure).
 */
export function useRpc() {
  const [busy, setBusy] = useState<string | null>(null);
  const run = useCallback(async <T = any>(op: string, args: Record<string, unknown>, done?: string, key = op): Promise<T | undefined> => {
    setBusy(key);
    try {
      const reply = await connection.rpc<T>(op, args);
      if (done) connection.notify(done, 'success');
      // null, not undefined, for a reply without data: undefined means it failed.
      return (reply ?? null) as T;
    } catch (e) {
      connection.notify(e instanceof Error ? e.message : String(e), 'error');
      return undefined;
    } finally {
      setBusy(null);
    }
  }, []);
  return { busy, run };
}
