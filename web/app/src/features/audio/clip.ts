// Short sounds played on click (a filler's recording): one at a time.

let current: HTMLAudioElement | null = null;
let currentDone: (() => void) | null = null;

/** Play `src`; `onEnd` runs when it ends, fails or another clip replaces it. Resolves false if it could not play. */
export function playClip(src: string, onEnd?: () => void): Promise<boolean> {
  stopClip();
  if (typeof Audio === 'undefined') return Promise.resolve(false);
  const a = new Audio(src);
  current = a;
  currentDone = onEnd ?? null;
  const done = () => {
    if (current === a) {
      current = null;
      const cb = currentDone;
      currentDone = null;
      cb?.();
    }
  };
  a.onended = done;
  a.onerror = done;
  return a.play().then(
    () => true,
    () => {
      done();
      return false;
    },
  );
}

export function stopClip() {
  if (current) {
    current.pause();
    const cb = currentDone;
    current = null;
    currentDone = null;
    cb?.();
  }
}
