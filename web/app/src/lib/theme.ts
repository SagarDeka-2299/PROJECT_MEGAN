// Light, dark or the system's: the choice is kept (when storage allows).

import { useEffect, useState } from 'react';

export type ThemeChoice = 'system' | 'light' | 'dark';

const KEY = 'vesper-theme';

export function readTheme(): ThemeChoice {
  try {
    const t = localStorage.getItem(KEY);
    return t === 'light' || t === 'dark' ? t : 'system';
  } catch {
    return 'system';
  }
}

export function applyTheme(choice: ThemeChoice) {
  const root = document.documentElement;
  if (choice === 'system') delete root.dataset.theme;
  else root.dataset.theme = choice;
  try {
    if (choice === 'system') localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, choice);
  } catch {
    /* not kept */
  }
}

/** Whether the page shows dark right now. */
export function isDark(): boolean {
  const t = document.documentElement.dataset.theme;
  if (t === 'dark') return true;
  if (t === 'light') return false;
  return typeof matchMedia === 'function' && matchMedia('(prefers-color-scheme: dark)').matches;
}

/** The theme choice, and whether it resolves to dark (charts re-read colours on change). */
export function useTheme(): { choice: ThemeChoice; dark: boolean; set: (c: ThemeChoice) => void } {
  const [choice, setChoice] = useState<ThemeChoice>(readTheme);
  const [dark, setDark] = useState(isDark);
  useEffect(() => {
    // Follow every change: the system's, and a toggle anywhere on the page.
    const on = () => {
      setDark(isDark());
      setChoice(readTheme());
    };
    const mq = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: dark)') : null;
    mq?.addEventListener('change', on);
    const watch = typeof MutationObserver === 'function' ? new MutationObserver(on) : null;
    watch?.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
    return () => {
      mq?.removeEventListener('change', on);
      watch?.disconnect();
    };
  }, []);
  const set = (c: ThemeChoice) => {
    applyTheme(c);
    setChoice(c);
    setDark(isDark());
  };
  return { choice, dark, set };
}

/** A CSS variable's current value (for canvas and chart colours). */
export function cssVar(name: string, fallback = '#888'): string {
  if (typeof getComputedStyle !== 'function') return fallback;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}
