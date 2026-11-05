// Colours for charts and canvases, read from the theme's CSS variables so
// they follow light and dark. Re-read them when the theme changes
// (`useTheme().dark` as a dependency).

import { cssVar } from '../../lib/theme';

export const EMOTIONS = ['joy', 'gratitude', 'interest', 'surprise', 'neutral', 'confusion', 'impatience', 'frustration', 'anger', 'sadness', 'fear'] as const;
export type Emotion = (typeof EMOTIONS)[number];

/** The categorical chart colours, in order. */
export function chartColors(): string[] {
  return [1, 2, 3, 4, 5, 6, 7, 8].map((i) => cssVar(`--chart-${i}`));
}

/** An emotion's colour. */
export function emotionColor(e: string): string {
  return cssVar(`--emo-${e}`, cssVar('--emo-neutral'));
}

/** The colours charts draw axes, grid and labels with. */
export function axisColors() {
  return { grid: cssVar('--chart-grid'), text: cssVar('--muted'), ink: cssVar('--ink-2'), surface: cssVar('--surface') };
}

/** A mood (−1..1) as a colour from red through neutral to green. */
export function moodColor(v: number | null | undefined): string {
  if (v === null || v === undefined) return cssVar('--emo-neutral');
  if (v >= 0.15) return cssVar('--success');
  if (v <= -0.15) return cssVar('--error');
  return cssVar('--muted');
}
