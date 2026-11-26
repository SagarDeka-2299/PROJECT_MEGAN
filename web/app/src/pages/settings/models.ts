// The kinds of model VESPER runs and the models on each list (classic
// MODEL_TYPES, MODEL_BUILT_IN, modelsOf, modelNote, modelUse). Deepgram and
// Fish Audio are built in; everything else speaks an OpenAI-compatible API
// (OpenRouter's by default), with whichever secret it was added with.

export type ModelKind = 'stt' | 'llm' | 'judge' | 'tts' | 'cache';

export const MODEL_TYPES: Record<ModelKind, { title: string; about: string; list: string; fits?: (m: any) => boolean; fallbacks?: boolean; checked: boolean }> = {
  stt: { title: 'Speech to text', about: 'Turns the caller’s speech into words.', list: 'transcription', fallbacks: true, checked: true },
  llm: { title: 'LLM', about: 'Writes VESPER’s replies and calls tools (System 2).', list: 'text', fits: (m) => m.supported_parameters?.includes('tools'), fallbacks: true, checked: true },
  judge: { title: 'System 1', about: 'A small, fast model on every pause: is the turn over, which filler fits.', list: 'decisions', fits: (m) => m.endpoints?.includes('/api/alpha/decisions') ?? true, fallbacks: true, checked: true },
  tts: { title: 'Text to speech', about: 'VESPER’s voice.', list: 'speech', fits: (m) => !!m.supported_voices?.length, fallbacks: true, checked: true },
  cache: { title: 'Embeddings', about: 'Finds prepared answers by meaning (the semantic cache).', list: 'embeddings', checked: false },
};
export const KINDS = Object.keys(MODEL_TYPES) as ModelKind[];

export const MODEL_BUILT_IN: Partial<Record<ModelKind, { provider: string; id: string; name: string; note: string }[]>> = {
  stt: [
    { provider: 'deepgram', id: 'flux-general-multi', name: 'Flux', note: 'Live · English, Hindi and 8 more languages, even mixed' },
    { provider: 'deepgram', id: 'nova-3', name: 'Nova 3', note: 'Live · Follows English and Hindi, even mixed' },
  ],
  tts: [
    { provider: 'fish', id: 's2.1-pro-free', name: 'S2.1 Pro Free', note: 'Free · Expressive, with free-form feeling cues' },
    { provider: 'fish', id: 's2.1-pro', name: 'S2.1 Pro', note: '$15 / 1M bytes · The same voice, with speed guarantees' },
    { provider: 'fish', id: 'drama-3', name: 'Drama 3', note: '$10 / 1M bytes, $50 from Nov 12 · Directed like an actor. Needs Fish API credit' },
  ],
};

const TITLES: Record<string, string> = { openrouter: 'OpenRouter', deepgram: 'Deepgram', fish: 'Fish Audio', elevenlabs: 'ElevenLabs', gemini: 'Gemini', openai: 'OpenAI', groq: 'Groq', together: 'Together', local: 'Local server' };
export const secretTitle = (name: string) => TITLES[name] || name;
export const isOpenRouter = (p: any) => !!p?.base_url?.includes('openrouter.ai');
export const providerOf = (base: any, name: string) => base?.providers?.find((p: any) => p.name === name);

export interface ModelRow {
  provider: string;
  id: string;
  name?: string;
  note?: string;
  price?: string;
  voice?: string;
  /** TTS: the voices chosen for it, which agents pick from. */
  voices?: string[];
  first_ms?: number;
  streamed?: boolean;
  added?: boolean;
}

/** The models on a kind's list: built in, added, and the one in use and the default even if never added. */
export function modelsOf(base: any, cfg: any, kind: ModelKind): ModelRow[] {
  const added: ModelRow[] = (base?.providers || []).flatMap((p: any) => (p.models || []).filter((m: any) => m.kind === kind).map((m: any) => ({ ...m, provider: p.name, added: true })));
  const list: ModelRow[] = [...(MODEL_BUILT_IN[kind] || []).filter((b) => !added.some((m) => m.provider === b.provider && m.id === b.id)), ...added];
  for (const r of [base?.defaults?.[kind], cfg?.[kind]]) if (r?.provider && !list.some((m) => m.provider === r.provider && m.id === r.model)) list.unshift({ provider: r.provider, id: r.model });
  return list;
}

/** One line about a model: who serves it, its price, how fast its check was. */
export function modelNote(kind: ModelKind, m: ModelRow): string {
  if (m.note && !m.added) return m.note;
  const took = !m.first_ms ? '' : m.first_ms < 1000 ? `${m.first_ms} ms` : `${(m.first_ms / 1000).toFixed(1)} s`;
  const speed = !took ? '' : kind === 'judge' || kind === 'stt' ? `${took} to answer` : `${m.streamed ? 'Streams' : 'All at once'}, ${took} to start`;
  return [secretTitle(m.provider), m.price, speed, m.note].filter(Boolean).join(' · ');
}

/** Put a model to work for its kind, in `cfg`; `voice`: the one it was added with. */
export function modelUse(base: any, cfg: any, kind: ModelKind, provider: string, id: string, voice?: string) {
  const from = cfg[kind].provider;
  cfg[kind].provider = provider;
  cfg[kind].model = id;
  if (kind === 'judge') cfg.judge.endpoint = isOpenRouter(providerOf(base, provider)) ? 'decisions' : 'chat';
  if (kind === 'tts') {
    if (voice) cfg.tts.voice = voice;
    else if (from !== provider) cfg.tts.voice = base.defaults.tts.voice;
  }
}

/** An OpenRouter list price, per million tokens. */
export function listPrice(kind: ModelKind, m: any): string {
  if (kind !== 'llm' && kind !== 'judge') return '';
  const per = (v: number) => +(v * 1e6).toFixed(2);
  const a = +m.pricing?.prompt;
  const b = +m.pricing?.completion;
  return Number.isFinite(a) && Number.isFinite(b) ? (a + b === 0 ? 'Free' : `$${per(a)} in · $${per(b)} out`) : '';
}

/** The model's display name on a kind's list. */
export const modelName = (base: any, cfg: any, kind: ModelKind, provider: string, id: string) => modelsOf(base, cfg, kind).find((m) => m.provider === provider && m.id === id)?.name || id;
