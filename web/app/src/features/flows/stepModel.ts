// The model an AI step runs on (the LLM's, or System 1's: the turn judge's),
// and what it takes: text, pictures, audio, video. From OpenRouter's public
// model list (input_modalities), fetched once a page load; a model that isn't
// OpenRouter's is taken to read text only.

import { useEffect, useState } from 'react';

/** A step's model: its name, what it takes, and whether it can find things in pictures. */
export interface StepModel {
  id: string;
  name: string;
  inputs: Set<string>;
  /** On OpenRouter's list (else only text is offered). */
  known: boolean;
  /** Serves "find in picture" (TypeSafe's own endpoints, from Jev 1.14). */
  box: boolean;
}

/** What a model takes, as words. */
export const MODALITY: Record<string, string> = { text: 'Text', image: 'Pictures', audio: 'Audio', video: 'Video' };

const listed = new Map<string, any>();
let asked: Promise<void> | null = null;
function load(): Promise<void> {
  if (!asked)
    asked = Promise.all(
      ['decisions', 'text'].map((m) =>
        fetch(`https://openrouter.ai/api/v1/models?output_modalities=${m}`)
          .then((r) => r.json())
          .then((j) => (j?.data || []).forEach((x: any) => listed.set(x.id, x)))
          .catch(() => {}),
      ),
    ).then(() => {});
  return asked;
}

/** The model a step of this kind (`llm` or `judge`) runs on, from the settings' route and providers. */
export function stepModel(route: { provider?: string; model?: string } | undefined, providers: any[] = []): StepModel {
  const provider = providers.find((p) => p.name === route?.provider);
  const m = provider?.base_url?.includes('openrouter.ai') && listed.get(route?.model || '');
  if (!m) return { id: route?.model || '', name: route?.model || 'No model', inputs: new Set(['text']), known: false, box: false };
  const box = /^~?typesafe\//.test(m.id) && !/jev-1\.(\d|1[0-3])$/.test(m.id);
  return { id: m.id, name: m.name || m.id, inputs: new Set(m.architecture?.input_modalities || ['text']), known: true, box };
}

/** The LLM's and System 1's models, refreshed once OpenRouter's list has come (only fetched when a route is OpenRouter's). */
export function useStepModels(settings?: { cfg?: any; base?: any } | null): { llm: StepModel; judge: StepModel } {
  const [, redraw] = useState(0);
  const providers = settings?.base?.providers || [];
  const routes = [settings?.cfg?.llm, settings?.cfg?.judge];
  const wants = routes.some((r) => providers.find((p: any) => p.name === r?.provider)?.base_url?.includes('openrouter.ai'));
  useEffect(() => {
    if (!wants) return;
    let live = true;
    void load().then(() => live && redraw((n) => n + 1));
    return () => {
      live = false;
    };
  }, [wants]);
  return { llm: stepModel(routes[0], providers), judge: stepModel(routes[1], providers) };
}
