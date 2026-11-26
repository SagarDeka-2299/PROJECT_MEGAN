// Voices, in one place: the caller's voice (enrollment), the fillers both
// sides say (side by side), and VESPER's own voice.

import { Microphone, Pause, Play, Plus, SpeakerHigh, Sparkle, Stop, Trash, UploadSimple, UserSound, X } from '@phosphor-icons/react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Badge, Button, Card, CardBody, Field, IconButton, Input, Select, Switch, cn } from '../../../components/ui';
import { url } from '../../../lib/api';
import { connection, useConnection } from '../../../lib/connection';
import { navigate } from '../../../lib/router';
import { RATE, base64I16, decodeFile, peaks, wavBlob } from '../audio';
import { hearVoice, useHearing } from '../checks';
import { draft, useSettings } from '../draft';
import { modelName, providerOf, secretTitle } from '../models';
import { rememberVoice, voiceName } from '../providers';
import { VoicePicker } from '../VoicePicker';
import { AgentVoices } from './AgentVoices';
import { CardHeader, Disclosure, Labelled, NumberSetting, ResetButton, SectionHead, StringList } from '../parts';
import type { SectionProps } from '../SettingsPage';

const MIN_S = 8;
const MAX_S = 60;

export default function VoicesSection({ parts }: SectionProps) {
  const agentRef = useRef<HTMLDivElement>(null);
  const fillersRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = parts[0] === 'agent' ? agentRef.current : parts[0] === 'fillers' ? fillersRef.current : null;
    el?.scrollIntoView({ block: 'start' });
  }, [parts]);
  return (
    <>
      <SectionHead title="Voices">Who VESPER listens to, what both of you say to keep a conversation going, and how VESPER sounds.</SectionHead>
      <div className="grid gap-4">
        <YourVoice />
        <div ref={fillersRef} className="scroll-mt-20">
          <Fillers />
        </div>
        <div ref={agentRef} className="scroll-mt-20">
          <AgentVoice />
        </div>
        <AgentVoices />
      </div>
    </>
  );
}

// ── The caller's voice: record or upload → listen back → save; vesperd makes the voiceprint ──

function Waveform({ pcm, label }: { pcm: Float32Array; label: string }) {
  const bars = peaks(pcm, 120);
  return (
    <svg viewBox="0 0 240 40" preserveAspectRatio="none" className="h-10 w-full text-voice-user" role="img" aria-label={label}>
      {bars.map((p, i) => {
        const h = Math.max(1.5, p * 38);
        return <rect key={i} x={i * 2} y={20 - h / 2} width={1.3} height={h} rx={0.6} fill="currentColor" />;
      })}
    </svg>
  );
}

function YourVoice() {
  const voice = useConnection((s) => s.voice);
  const control = useConnection((s) => s.control);
  const live = useConnection((s) => s.status === 'connected');
  const inCall = useConnection((s) => s.call.active || s.starting);
  const [pcm, setPcm] = useState<Float32Array | null>(null);
  const [wav, setWav] = useState<string | null>(null);
  const [rec, setRec] = useState<{ stop: () => void; t0: number } | null>(null);
  const [secs, setSecs] = useState(0);
  const [level, setLevel] = useState(0);
  const [busy, setBusy] = useState<'enroll' | 'forget_voice' | null>(null);
  const [note, setNote] = useState<{ text: string; kind?: 'ok' | 'bad' } | null>(null);
  const file = useRef<HTMLInputElement>(null);
  const enrolled = !!voice?.enrolled;
  const [savedKey, setSavedKey] = useState(() => Date.now());

  // vesperd's answer: a new `voice` frame (success) or an `error` frame.
  useEffect(() => {
    if (!busy) return;
    const offVoice = connection.onFrame('voice', (f) => {
      const v = f.voice;
      if (busy === 'enroll' && v.enrolled) {
        setNote({ text: `Saved ✓ ${Math.round(v.seconds)} s of your voice. From your next call only you start turns and interrupt.`, kind: 'ok' });
        cancel();
        setSavedKey(Date.now());
      } else if (busy === 'forget_voice') setNote({ text: 'Voice forgotten. VESPER hears everyone again.', kind: 'ok' });
      else setNote({ text: 'Saving failed.', kind: 'bad' });
      setBusy(null);
    });
    const offError = connection.onFrame('error', (f) => {
      setNote({ text: busy === 'enroll' ? `Saving failed: ${f.message}` : `Could not forget it: ${f.message}`, kind: 'bad' });
      setBusy(null);
    });
    return () => {
      offVoice();
      offError();
    };
  }, [busy]);

  useEffect(() => () => (wav ? URL.revokeObjectURL(wav) : undefined), [wav]);

  const preview = (x: Float32Array) => {
    const cut = x.length > MAX_S * RATE ? x.subarray(0, MAX_S * RATE) : x;
    setPcm(cut);
    setWav(URL.createObjectURL(wavBlob(cut)));
    setNote({ text: x.length > MAX_S * RATE ? `Using the first ${MAX_S} s. Listen back, then save it or cancel.` : 'Listen back, then save it or cancel.' });
  };
  const cancel = () => {
    setPcm(null);
    setWav(null);
  };
  const record = async () => {
    if (rec) return rec.stop();
    const ctx = new AudioContext({ sampleRate: RATE });
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 } });
    } catch (e) {
      void ctx.close();
      return setNote({ text: `Microphone unavailable: ${(e as Error).message}`, kind: 'bad' });
    }
    const src = ctx.createMediaStreamSource(stream);
    const node = ctx.createScriptProcessor(4096, 1, 1);
    const chunks: Float32Array[] = [];
    let lvl = 0;
    node.onaudioprocess = (e) => {
      const x = e.inputBuffer.getChannelData(0);
      chunks.push(x.slice());
      lvl = Math.sqrt(x.reduce((a, s) => a + s * s, 0) / x.length);
    };
    src.connect(node);
    node.connect(ctx.destination);
    const t0 = performance.now();
    const stop = () => {
      clearInterval(tick);
      stream.getTracks().forEach((t) => t.stop());
      void ctx.close();
      setRec(null);
      const all = new Float32Array(chunks.reduce((a, c) => a + c.length, 0));
      let o = 0;
      for (const c of chunks) {
        all.set(c, o);
        o += c.length;
      }
      preview(all);
    };
    const tick = setInterval(() => {
      const s = (performance.now() - t0) / 1000;
      setSecs(s);
      setLevel(Math.min(100, ((20 * Math.log10(lvl + 1e-9) + 60) / 50) * 100));
      if (s >= MAX_S) stop();
    }, 100);
    setSecs(0);
    setRec({ stop, t0 });
    setNote({ text: 'Read anything aloud in your normal voice, in a quiet room. Longer gives a stronger voiceprint.' });
  };
  const upload = async (f: File) => {
    try {
      preview(await decodeFile(f));
    } catch (e) {
      setNote({ text: `Could not read that file: ${(e as Error).message || e}`, kind: 'bad' });
    }
  };
  const send = (cmd: any) => {
    if (connection.send(cmd)) {
      setBusy(cmd.op);
      setNote({ text: cmd.op === 'enroll' ? 'Saving… vesperd is making your voiceprint.' : 'Forgetting your voice…' });
    }
  };
  const short = !!pcm && pcm.length < MIN_S * RATE;
  const left = MIN_S - secs;
  return (
    <Card>
      <CardHeader
        icon={<UserSound size={16} />}
        title="Your voice"
        subtitle="Once saved, only your voice starts turns and interrupts VESPER."
        actions={<Badge tone={enrolled ? 'user' : 'neutral'} dot={enrolled}>{enrolled ? `Enrolled · ${Math.round(voice.seconds)} s` : 'Not enrolled'}</Badge>}
      />
      <CardBody className="grid gap-3">
        <p className={cn('text-[13px]', note?.kind === 'bad' ? 'text-error' : note?.kind === 'ok' ? 'text-success' : 'text-muted')} role="status">
          {note?.text ?? `Record or upload at least ${MIN_S} s of your voice.`}
        </p>
        {enrolled && !pcm && !rec && (
          <div className="grid gap-1">
            <span className="text-xs text-muted">Saved recording · what vesperd uses</span>
            <audio controls preload="none" src={url(`/voice/enroll.wav?t=${savedKey}`)} className="h-9 w-full max-w-md" aria-label="Your saved recording" />
          </div>
        )}
        {rec && (
          <div className="grid gap-2 rounded-xl border border-hairline bg-canvas-soft p-3" aria-live="polite">
            <div className="flex items-baseline gap-2">
              <span className="font-display text-3xl font-light tabular text-ink">{left > 0 ? left.toFixed(1) : '✓'}</span>
              <span className="text-[13px] text-muted">{left > 0 ? 'seconds to go — keep reading' : 'minimum reached — stop whenever you like'}</span>
              <span className="ml-auto font-mono text-xs text-muted">{`${secs.toFixed(1)} s / ${MAX_S} s`}</span>
            </div>
            <div className="h-1.5 overflow-hidden rounded-full bg-surface-3" role="progressbar" aria-label="Progress to the minimum" aria-valuenow={Math.round(Math.min(100, (secs / MIN_S) * 100))}>
              <div className={cn('h-full rounded-full', left > 0 ? 'bg-accent' : 'bg-success')} style={{ width: `${Math.min(100, (secs / MIN_S) * 100)}%` }} />
            </div>
            <div className="h-1 overflow-hidden rounded-full bg-surface-3" aria-label="Microphone level">
              <div className="h-full bg-voice-user transition-[width] duration-100" style={{ width: `${level}%` }} />
            </div>
          </div>
        )}
        {pcm && wav && (
          <div className="grid gap-2 rounded-xl border border-hairline p-3">
            <Waveform pcm={pcm} label="Your recording" />
            <audio controls src={wav} className="h-9 w-full" aria-label="Your recording" />
            <div className="flex flex-wrap items-center gap-2">
              <span className={cn('text-xs', short ? 'text-error' : 'text-muted')}>{short ? `${(pcm.length / RATE).toFixed(1)} s — too short, record at least ${MIN_S} s` : `${(pcm.length / RATE).toFixed(1)} s`}</span>
              <span className="flex-1" />
              <Button size="sm" variant="ghost" onClick={cancel} disabled={!!busy}>
                Cancel
              </Button>
              <Button size="sm" variant="primary" onClick={() => send({ op: 'enroll', pcm: base64I16(pcm) })} disabled={!live || !control || short} loading={busy === 'enroll'}>
                Save
              </Button>
            </div>
          </div>
        )}
        {!pcm && (
          <div className="flex flex-wrap items-center gap-2">
            <Button variant={rec ? 'danger' : 'primary'} icon={rec ? <Stop size={14} weight="fill" /> : <Microphone size={14} />} onClick={record} disabled={(!rec && inCall) || !!busy} title={!rec && inCall ? 'Not during a call' : undefined}>
              {rec ? 'Stop' : 'Record'}
            </Button>
            {!rec && (
              <Button icon={<UploadSimple size={14} />} onClick={() => file.current?.click()} disabled={!!busy}>
                Upload
              </Button>
            )}
            <input
              ref={file}
              type="file"
              accept="audio/*"
              hidden
              onChange={(e) => {
                const f = e.target.files?.[0];
                e.target.value = '';
                if (f) void upload(f);
              }}
            />
            <span className="flex-1" />
            {enrolled && !rec && (
              <Button variant="ghost" onClick={() => send({ op: 'forget_voice' })} disabled={!live || !control} loading={busy === 'forget_voice'}>
                Forget voice
              </Button>
            )}
          </div>
        )}
        {!control && <p className="text-xs text-warn">vesperd is in observe-only mode ([remote] control is off): changes can’t be saved.</p>}
      </CardBody>
    </Card>
  );
}

// ── Fillers: both sides, in one place ──

function Side({ who, tone, title, children }: { who: string; tone: 'user' | 'agent'; title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="grid content-start gap-4 rounded-xl border border-hairline p-3 sm:p-4">
      <div className="flex items-center gap-2">
        <span className={cn('grid size-7 place-items-center rounded-full text-white', tone === 'user' ? 'bg-voice-user' : 'bg-voice-agent')} aria-hidden>
          {tone === 'user' ? <UserSound size={14} weight="fill" /> : <Sparkle size={14} weight="fill" />}
        </span>
        <div>
          <h3 className="text-[14px] font-semibold text-ink">{title}</h3>
          <p className="text-xs text-muted">{who}</p>
        </div>
      </div>
      {children}
    </section>
  );
}

function Fillers() {
  const { cfg } = useSettings();
  const voice = useConnection((s) => s.voice);
  const control = useConnection((s) => s.control);
  const live = useConnection((s) => s.status === 'connected');
  const items: any[] = useMemo(() => voice?.fillers ?? [], [voice]);
  const clones = (voice?.agent?.provider ?? cfg.tts.provider) === 'fish';
  const enrolled = !!voice?.enrolled;
  const [text, setText] = useState('');
  const [adding, setAdding] = useState<string | null>(null);
  const [note, setNote] = useState<{ text: string; kind?: 'ok' | 'bad' } | null>(null);
  const [playing, setPlaying] = useState<number | null>(null);
  const audio = useRef<HTMLAudioElement | null>(null);

  useEffect(() => {
    if (adding && items.some((f) => f.text === adding)) {
      setNote({ text: `Added “${adding}” in your voice.`, kind: 'ok' });
      setAdding(null);
    }
  }, [items, adding]);
  useEffect(() => {
    if (!adding) return;
    return connection.onFrame('error', (f) => {
      setNote({ text: `Could not add “${adding}”: ${f.message}`, kind: 'bad' });
      setAdding(null);
    });
  }, [adding]);
  useEffect(() => () => audio.current?.pause(), []);

  const play = (f: any) => {
    audio.current?.pause();
    if (playing === f.id) return setPlaying(null);
    const a = new Audio(url(f.audio));
    audio.current = a;
    setPlaying(f.id);
    a.onended = () => setPlaying(null);
    a.onerror = () => {
      setPlaying(null);
      connection.notify('Could not play that filler', 'error');
    };
    a.play().catch(() => setPlaying(null));
  };
  const canAdd = live && control && enrolled && clones;
  const why = !enrolled ? 'Enroll your voice first: fillers are spoken in your cloned voice.' : !clones ? 'Cloning your voice needs Fish Audio as VESPER’s text to speech (Models).' : !control ? 'Observe only: changes can’t be made.' : null;

  return (
    <Card>
      <CardHeader icon={<SpeakerHigh size={16} />} title="Fillers" subtitle="The little sounds that keep a conversation going, from both sides." />
      <CardBody className="grid gap-3 lg:grid-cols-2">
        <Side tone="user" title="You say" who="Said over VESPER, these keep it talking instead of stopping. Spoken in your cloned voice.">
          <div className="grid gap-1.5">
            <div className="flex items-center gap-2">
              <span className="text-[13px] font-medium text-ink-2">Your fillers</span>
              <Badge>{`${items.length} filler${items.length === 1 ? '' : 's'}`}</Badge>
            </div>
            <ul className="flex flex-wrap gap-1.5" aria-label="Your fillers">
              {items.map((f) => (
                <li key={f.id} title={`${f.sounds} sound${f.sounds === 1 ? '' : 's'} learned · ${f.source}`} className={cn('inline-flex h-7 items-center gap-0.5 rounded-full bg-[color-mix(in_srgb,var(--voice-user)_12%,var(--surface))] pl-1 pr-1 text-[13px] text-ink-2', playing === f.id && 'ring-2 ring-voice-user')}>
                  {f.audio ? (
                    <button type="button" onClick={() => play(f)} aria-label={`${playing === f.id ? 'Stop' : 'Play'} ${f.text}`} className="inline-flex h-6 items-center gap-1 rounded-full px-1.5 hover:bg-[color-mix(in_srgb,var(--voice-user)_18%,var(--surface))]">
                      {playing === f.id ? <Pause size={11} weight="fill" /> : <Play size={11} weight="fill" />}
                      {f.text}
                    </button>
                  ) : (
                    <span className="px-1.5">{f.text}</span>
                  )}
                  {f.source === 'learned' && <span className="rounded-full bg-surface px-1.5 text-[10px] font-medium uppercase tracking-wide text-voice-user">learned</span>}
                  <button type="button" disabled={!live || !control} aria-label={`Remove ${f.text}`} onClick={() => connection.send({ op: 'remove_filler', id: f.id })} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink disabled:opacity-40">
                    <X size={12} />
                  </button>
                </li>
              ))}
              {!items.length && <li className="text-xs text-muted">No fillers yet. Enroll your voice, or add one.</li>}
            </ul>
          </div>
          <form
            className="grid gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              const t = text.trim();
              if (!t || !canAdd) return;
              if (connection.send({ op: 'add_filler', text: t })) {
                setAdding(t);
                setNote({ text: `Speaking “${t}” in your cloned voice…` });
                setText('');
              }
            }}
          >
            <label htmlFor="filler-new" className="text-[13px] font-medium text-ink-2">
              Add one
            </label>
            <div className="flex gap-2">
              <Input id="filler-new" value={text} maxLength={24} placeholder="e.g. Yeah sure" disabled={!canAdd} onChange={(e) => setText(e.target.value)} aria-describedby="filler-note" />
              <Button type="submit" icon={<Plus size={14} />} disabled={!canAdd || !text.trim() || !!adding} loading={!!adding}>
                Add
              </Button>
            </div>
            <p id="filler-note" className={cn('text-xs', note?.kind === 'bad' ? 'text-error' : note?.kind === 'ok' ? 'text-success' : 'text-muted')} role="status">
              {note?.text ?? why ?? 'Fillers you say in calls are learned too.'}
            </p>
          </form>
          <Switch checked={!!cfg.fillers.enabled} onChange={(v) => draft.setAt('fillers.enabled', v)} label="Keep VESPER talking over your fillers" hint="Off: any sound over VESPER pauses it until it is transcribed." />
          <Disclosure title="Starting fillers and matching">
            <StringList label="Starting fillers" hint="Spoken in your cloned voice when you enroll." items={cfg.fillers.presets} onChange={(v) => draft.setAt('fillers.presets', v)} reset="fillers.presets" placeholder="e.g. Haan" max={24} tone="user" />
            <NumberSetting path="fillers.threshold" label="How close a sound must be to count" hint="0.70–0.90; each filler then learns its own." min={0.7} max={0.9} step={0.01} />
          </Disclosure>
        </Side>
        <Side tone="agent" title="VESPER says" who="Said in VESPER’s voice, picked by System 1 as you talk.">
          <StringList label="Backchannels" hint="Said while you are still talking, to show it’s listening. Voiced once at call start." items={cfg.judge.fillers} onChange={(v) => draft.setAt('judge.fillers', v)} reset="judge.fillers" placeholder="e.g. Mm-hmm." tone="agent" />
          <StringList label="Nudges" hint="Said when you go quiet mid-sentence, to invite you to go on." items={cfg.judge.nudges} onChange={(v) => draft.setAt('judge.nudges', v)} reset="judge.nudges" placeholder="e.g. Still with me?" tone="agent" />
          <StringList label="Repairs" hint="Said when the words made no sense, to ask again (once in a row). Empty: never asks." items={cfg.judge.repairs} onChange={(v) => draft.setAt('judge.repairs', v)} reset="judge.repairs" placeholder="e.g. Sorry, can you repeat that?" tone="agent" />
          {!cfg.judge.enabled && <p className="text-xs text-warn">System 1 is off (Models), so VESPER says none of these.</p>}
        </Side>
      </CardBody>
    </Card>
  );
}

// ── VESPER's voice ──

function AgentVoice() {
  const { base, cfg } = useSettings();
  const tts = cfg.tts;
  const hearing = useHearing();
  const [error, setError] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const listed = !!providerOf(base, tts.provider)?.has_voices;
  const named = voiceName(cfg, tts.provider, tts.voice);
  const fish = tts.provider === 'fish';
  const key = `${tts.provider}|${tts.model}|${tts.voice}`;
  const hear = async () => {
    setError(null);
    const e = await hearVoice(tts.provider, tts.model, tts.voice.trim());
    if (e) setError(e);
  };
  const editList = (field: 'cast' | 'pronunciations', fn: (l: any[]) => void) => draft.edit((c) => fn(c.tts[field]));
  return (
    <Card>
      <CardHeader
        icon={<Sparkle size={16} />}
        title="VESPER’s voice"
        subtitle={`${modelName(base, cfg, 'tts', tts.provider, tts.model)} · ${secretTitle(tts.provider)}`}
        actions={
          <Button size="sm" variant="ghost" onClick={() => navigate('settings', ['models'])}>
            Change model
          </Button>
        }
      />
      <CardBody className="grid gap-4">
        <div className="grid gap-4 sm:grid-cols-[1fr_auto] sm:items-end">
          <Field
            label={<Labelled text="Voice" path="tts.voice" />}
            hint={named !== tts.voice ? `${named} · from ${secretTitle(tts.provider)}’s list.` : fish ? 'A Fish Audio voice ID (from fish.audio).' : listed ? `Choose one from ${secretTitle(tts.provider)}’s list, or type its ID.` : 'The voice’s name or ID on this provider.'}
            error={!tts.voice.trim() ? 'A voice is needed' : undefined}
          >
            {(p) => (
              <div className="flex gap-1.5">
                <Input {...p} spellCheck={false} className="font-mono text-[13px]" value={tts.voice} onChange={(e) => draft.setAt('tts.voice', e.target.value)} />
                {listed && (
                  <Button icon={<UserSound size={14} />} onClick={() => setPicking(true)}>
                    Choose
                  </Button>
                )}
              </div>
            )}
          </Field>
          <Button icon={hearing === key ? undefined : <Play size={14} weight="fill" />} loading={hearing === key} onClick={hear} disabled={!tts.voice.trim()} className="sm:mb-[22px]">
            Play a sample
          </Button>
        </div>
        {picking && (
          <VoicePicker
            provider={tts.provider}
            model={tts.model}
            current={tts.voice}
            onClose={() => setPicking(false)}
            onPick={(v, info) =>
              draft.edit((c) => {
                c.tts.voice = v;
                if (info) rememberVoice(c, tts.provider, info);
              })
            }
          />
        )}
        {error && (
          <p className="-mt-2 text-xs text-error" role="alert">
            {error}
          </p>
        )}
        <div className="grid gap-4 sm:grid-cols-2">
          <NumberSetting path="tts.speed" label="Speed" hint="1 is normal." min={0.5} max={2} step={0.05} />
          {fish && (
            <Field label={<Labelled text="Latency" path="tts.latency" />} hint="Normal is the best quality, and the slowest.">
              {(p) => (
                <Select {...p} value={tts.latency} onChange={(e) => draft.setAt('tts.latency', e.target.value)}>
                  <option value="low">Low</option>
                  <option value="balanced">Balanced</option>
                  <option value="normal">Normal</option>
                </Select>
              )}
            </Field>
          )}
        </div>
        <Switch checked={!!tts.live} onChange={(v) => draft.setAt('tts.live', v)} label="Voice a whole reply in one live session" hint="No wait between sentences, where the provider has one. Off, or if it fails: one request per sentence." />
        {fish && (
          <Disclosure title="Fish Audio: expression and loudness">
            <div className="grid gap-4 sm:grid-cols-3">
              <NumberSetting path="tts.temperature" label="Expressiveness" hint="Higher is more varied." min={0} max={1} step={0.05} />
              <NumberSetting path="tts.top_p" label="Diversity" min={0} max={1} step={0.05} />
              <NumberSetting path="tts.volume_db" label="Volume" unit="dB" min={-20} max={20} step={0.5} />
            </div>
            <Switch checked={!!tts.normalize_loudness} onChange={(v) => draft.setAt('tts.normalize_loudness', v)} label="Even out loudness" />
            <Switch checked={!!tts.quality_guard} onChange={(v) => draft.setAt('tts.quality_guard', v)} label="Quality guard" hint="Fish Audio’s own check on each sentence." />
          </Disclosure>
        )}
        {fish && (
          <PairList
            title="The cast"
            hint="More voices the LLM can give lines to (a story, a role play)."
            reset="tts.cast"
            items={tts.cast}
            a={{ key: 'name', label: 'Name', placeholder: 'narrator' }}
            b={{ key: 'voice', label: 'Voice ID', placeholder: 'Fish Audio voice ID', mono: true }}
            onAdd={(x) => editList('cast', (l) => l.push(x))}
            onRemove={(i) => editList('cast', (l) => l.splice(i, 1))}
            onEdit={(i, k, v) => editList('cast', (l) => (l[i][k] = v))}
          />
        )}
        {fish && (
          <PairList
            title="Pronunciations"
            hint="How to say certain words, in the language’s phonemes (English: Arpabet; Chinese: pinyin; Japanese: romaji)."
            reset="tts.pronunciations"
            items={tts.pronunciations}
            a={{ key: 'word', label: 'Word', placeholder: 'VESPER' }}
            b={{ key: 'phonemes', label: 'Phonemes', placeholder: 'V EH1 S P ER0', mono: true }}
            onAdd={(x) => editList('pronunciations', (l) => l.push(x))}
            onRemove={(i) => editList('pronunciations', (l) => l.splice(i, 1))}
            onEdit={(i, k, v) => editList('pronunciations', (l) => (l[i][k] = v))}
          />
        )}
      </CardBody>
    </Card>
  );
}

/** Rows of two fields (a cast voice, a pronunciation). */
function PairList({
  title,
  hint,
  reset,
  items,
  a,
  b,
  onAdd,
  onRemove,
  onEdit,
}: {
  title: string;
  hint: string;
  reset: string;
  items: any[];
  a: { key: string; label: string; placeholder: string; mono?: boolean };
  b: { key: string; label: string; placeholder: string; mono?: boolean };
  onAdd: (x: any) => void;
  onRemove: (i: number) => void;
  onEdit: (i: number, key: string, v: string) => void;
}) {
  return (
    <div className="grid gap-2">
      <div className="flex items-center gap-1">
        <h3 className="text-[13px] font-medium text-ink-2">{title}</h3>
        <ResetButton path={reset} />
        <span className="flex-1" />
        <Button size="sm" variant="ghost" icon={<Plus size={14} />} onClick={() => onAdd({ [a.key]: '', [b.key]: '' })}>
          Add
        </Button>
      </div>
      <p className="-mt-1 text-xs text-muted">{hint}</p>
      {items.map((x, i) => {
        const missing = !String(x[a.key]).trim() || !String(x[b.key]).trim();
        return (
          <div key={i} className="grid grid-cols-[1fr_1fr_auto] items-start gap-2">
            <Input aria-label={`${a.label} ${i + 1}`} placeholder={a.placeholder} value={x[a.key]} onChange={(e) => onEdit(i, a.key, e.target.value)} className={a.mono ? 'font-mono text-[13px]' : undefined} aria-invalid={missing && !String(x[a.key]).trim() ? true : undefined} />
            <Input aria-label={`${b.label} ${i + 1}`} placeholder={b.placeholder} value={x[b.key]} onChange={(e) => onEdit(i, b.key, e.target.value)} className={b.mono ? 'font-mono text-[13px]' : undefined} aria-invalid={missing && !String(x[b.key]).trim() ? true : undefined} />
            <IconButton label={`Remove ${x[a.key] || `row ${i + 1}`}`} icon={<Trash size={14} />} onClick={() => onRemove(i)} />
          </div>
        );
      })}
      {items.some((x) => !String(x[a.key]).trim() || !String(x[b.key]).trim()) && <p className="text-xs text-error">Each row needs both fields, or vesperd won’t save it.</p>}
    </div>
  );
}
