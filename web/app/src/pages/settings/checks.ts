// Model checks and voice samples: `check_model` answered by a `checked` frame
// (classic onChecked, previewAskFor, onPreview). A sample is made once per
// model and voice: each one costs a little credit.

import { useEffect, useState } from 'react';
import { connection } from '../../lib/connection';
import { audioReady, playPcm } from './audio';
import { draft } from './draft';

let next = 1;
const waiting = new Map<string, (c: any) => void>();
let wired = false;
function wire() {
  if (wired) return;
  wired = true;
  connection.onFrame('checked', (f) => {
    const c = f.check;
    const done = c && waiting.get(String(c.id));
    if (done) {
      waiting.delete(String(c.id));
      done(c);
    }
  });
}

/** The typed (unsaved) secret for `provider`, so a check can use it. */
const editsFor = (provider: string) => ({ provider_edits: { [provider]: draft.get().cfg?.provider_edits?.[provider] || {} } });

/**
 * Try a model with a real call: resolves with the check (`ok`, `error`,
 * `first_ms`, `streamed`, `note`; with `preview`: `rate`, `pcm`). `text`: what
 * a preview says (empty: a sample sentence).
 */
export function checkModel(provider: string, model: Record<string, unknown>, preview = false, timeoutMs = 45_000, text = ''): Promise<any> {
  wire();
  const id = `${preview ? 'p' : 'c'}${Date.now()}-${next++}`;
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      waiting.delete(id);
      resolve({ ok: false, error: 'No answer from vesperd' });
    }, timeoutMs);
    waiting.set(id, (c) => {
      clearTimeout(timer);
      resolve(c);
    });
    const sent = connection.send({ op: 'check_model', id, provider, model, settings: editsFor(provider), ...(preview ? { preview: true, text } : {}) });
    if (!sent) {
      clearTimeout(timer);
      waiting.delete(id);
      resolve({ ok: false, error: 'Not connected to vesperd' });
    }
  });
}

const samples = new Map<string, { rate: number; pcm: string }>();
const listeners = new Set<() => void>();
let hearing: string | null = null;
const tell = () => listeners.forEach((l) => l());

/** Play a sample of `voice` on a text to speech model, saying `text` if given (made once, then replayed). */
export async function hearVoice(provider: string, model: string, voice: string, text = ''): Promise<string | null> {
  const key = `${provider}|${model}|${voice}${text ? `|${text}` : ''}`;
  audioReady();
  const kept = samples.get(key);
  if (kept) {
    playPcm(kept);
    return null;
  }
  hearing = key;
  tell();
  const c = await checkModel(provider, { id: model, kind: 'tts', voice }, true, 45_000, text);
  if (hearing === key) hearing = null;
  tell();
  if (!c.ok) return c.error || 'The sample could not be made';
  samples.set(key, c);
  playPcm(c);
  return null;
}

/** Which sample is being made now (`provider|model|voice`, then `|text` when one was given), if any. */
export function useHearing(): string | null {
  const [, bump] = useState(0);
  useEffect(() => {
    const l = () => bump((x) => x + 1);
    listeners.add(l);
    return () => {
      listeners.delete(l);
    };
  }, []);
  return hearing;
}
