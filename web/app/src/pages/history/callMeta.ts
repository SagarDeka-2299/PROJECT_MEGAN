// How a saved call is named and described in the list and its header.

import type { CallListItem } from '../../lib/api';
import { words } from '../../lib/format';

/** "Nov 3, 14:05". */
export function when(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
}

/** "Monday, November 3, 2026 at 14:05". */
export function whenLong(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleString(undefined, { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit' });
}

export const CHANNEL_WORD: Record<string, string> = { local: 'Local', browser: 'Browser', webrtc: 'WebRTC', phone: 'Phone' };

/** The call's name in the list: its summary, else its first words. */
export function callTitle(c: Pick<CallListItem, 'summary' | 'preview'>): string {
  return c.summary?.trim() || c.preview?.trim() || 'No words';
}

/** Does `c` match the search `q` (words in any order, over what the list shows)? */
export function matches(c: CallListItem, q: string): boolean {
  const terms = q.toLowerCase().split(/\s+/).filter(Boolean);
  if (!terms.length) return true;
  const hay = [c.summary, c.preview, c.peer, c.channel, CHANNEL_WORD[c.channel ?? ''], c.direction, c.emotion, c.outcome, c.requested_by, when(c.started_at), c.id].filter(Boolean).join(' ').toLowerCase();
  return terms.every((t) => hay.includes(t));
}

/** Quality (0–100) as a tone. */
export function qualityTone(q: number | null | undefined): 'success' | 'warn' | 'error' | 'neutral' {
  if (q === null || q === undefined) return 'neutral';
  return q >= 75 ? 'success' : q >= 50 ? 'warn' : 'error';
}

/** Mood (−1..1) as a tone. */
export function moodTone(v: number | null | undefined): 'success' | 'error' | 'neutral' {
  if (v === null || v === undefined) return 'neutral';
  return v >= 0.15 ? 'success' : v <= -0.15 ? 'error' : 'neutral';
}

export function moodLabel(c: Pick<CallListItem, 'emotion' | 'sentiment'>): string | null {
  if (c.emotion) return words(c.emotion);
  if (c.sentiment === null || c.sentiment === undefined) return null;
  return c.sentiment >= 0.15 ? 'Positive' : c.sentiment <= -0.15 ? 'Negative' : 'Neutral';
}
