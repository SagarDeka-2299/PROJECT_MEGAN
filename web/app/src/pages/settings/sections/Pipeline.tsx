// Pipeline: the timing of a turn, listening, replies, the semantic cache and
// recovering from failures; each field with its default and a reset.

import { Ear, Gauge, Lightning, Microphone, ShieldCheck, Timer } from '@phosphor-icons/react';
import type { ReactNode } from 'react';
import { Card, CardBody, Field, Select, Switch } from '../../../components/ui';
import { draft, getPath, useSettings } from '../draft';
import { CardHeader, Disclosure, Labelled, NumberSetting, SectionHead, TextSetting } from '../parts';

function Group({ icon, title, subtitle, children }: { icon: ReactNode; title: string; subtitle?: string; children: ReactNode }) {
  return (
    <Card>
      <CardHeader icon={icon} title={title} subtitle={subtitle} />
      <CardBody className="grid gap-4 sm:grid-cols-2">{children}</CardBody>
    </Card>
  );
}

function Toggle({ path, label, hint }: { path: string; label: string; hint?: string }) {
  const { cfg } = useSettings();
  return <Switch className="sm:col-span-2" checked={!!getPath(cfg, path)} onChange={(v) => draft.setAt(path, v)} label={<Labelled text={label} path={path} />} hint={hint} />;
}

export default function PipelineSection() {
  const { cfg } = useSettings();
  const n = (path: string, label: string, hint?: string, unit = 'ms', more: { min?: number; max?: number; step?: number } = {}) => <NumberSetting key={path} path={path} label={label} hint={hint} unit={unit} {...more} />;
  return (
    <>
      <SectionHead title="Pipeline">How a turn is timed and heard, from the next call. The defaults suit most rooms and phones; each field shows its own and can be reset.</SectionHead>
      <div className="grid gap-4">
        <Group icon={<Timer size={16} />} title="Turn taking" subtitle="When the caller has finished, and what happens in a pause.">
          {n('blueprint.silence_timeout_ms', 'Silence that ends a turn', 'The slow path, when System 1 is unsure.')}
          {n('blueprint.pause_flush_ms', 'Pause that sends speech on', 'Sent to STT and System 1 without ending the turn.')}
          {n('blueprint.speech_pad_after_ms', 'Audio kept after speech', 'A segment goes to STT with at least this much after the words.')}
          {n('blueprint.nudge_after_ms', 'Quiet before a nudge', 'After a turn System 1 rules unfinished.')}
          {n('blueprint.judge_min_chars', 'Shortest words System 1 is asked about', undefined, 'chars')}
        </Group>
        <Group icon={<Lightning size={16} />} title="Interruptions" subtitle="When the caller talks over VESPER.">
          <Toggle path="blueprint.resume_after_noise" label="A noise only pauses VESPER" hint="Words: the interruption stands. Nothing (a cough, a door, music): the reply resumes where it stopped. Off: any sound cancels at once." />
          {n('blueprint.resume_rewind_ms', 'Rewind when resuming', 'A resumed reply starts this far before the cut.')}
          {n('blueprint.output_lead_ms', 'Audio sent ahead', 'Bounds what is still in flight when the caller cuts in.')}
          {n('blueprint.output_latency_ms', 'Device delay', 'Calibrates what the caller heard before cutting in.')}
        </Group>
        <Group icon={<Ear size={16} />} title="Listening" subtitle="Who counts as speaking.">
          <Field label={<Labelled text="Voice detection" path="vad.backend" />} hint="Silero is a small model; energy is a loudness threshold (no model).">
            {(p) => (
              <Select {...p} value={cfg.vad.backend} onChange={(e) => draft.setAt('vad.backend', e.target.value)}>
                <option value="silero">Silero (model)</option>
                <option value="energy">Energy (loudness)</option>
              </Select>
            )}
          </Field>
          {cfg.vad.backend === 'energy' ? n('vad.energy_threshold', 'Loudness that counts as speech', 'RMS, 0 to 1.', '', { min: 0, max: 1, step: 0.001 }) : n('vad.threshold', 'Speech probability', '0 to 1; higher hears less.', '', { min: 0, max: 1, step: 0.01 })}
          <Toggle path="vad.isolate_voice" label="Only the caller’s voice goes on" hint="Told by your enrolled recording, or found by itself without one (to detection and to STT)." />
          <Toggle path="vad.hush" label="Take background voices and noise out" hint="Before isolation." />
          <Toggle path="vad.browser_noise_suppression" label="Ask the browser to suppress noise" hint="On the call’s microphone in this web app." />
          <Disclosure className="sm:col-span-2" title="Voice gate (with an enrolled voice)">
            <div className="grid gap-4 sm:grid-cols-3">
              {n('vad.gate_threshold', 'Likeness that counts as you', 'Cosine, 0 to 1.', '', { min: 0, max: 1, step: 0.01 })}
              {n('vad.gate_threshold_over_assistant', '…while VESPER speaks', 'Lower: your voice is mixed with VESPER’s.', '', { min: 0, max: 1, step: 0.01 })}
              {n('vad.gate_floor_dbfs', 'Quieter than this is not voice', undefined, 'dBFS', { min: -90, max: 0, step: 1 })}
            </div>
          </Disclosure>
        </Group>
        <Group icon={<Microphone size={16} />} title="Words and replies">
          <TextSetting path="stt.language" label="Language hint for speech to text" hint="ISO-639-1, e.g. en or hi. Empty: detected." placeholder="auto" />
          {n('llm.temperature', 'LLM temperature', 'Higher is more varied.', '', { min: 0, max: 2, step: 0.05 })}
          {n('blueprint.str_accumulator_min_len', 'Shortest sentence voiced alone', 'Before punctuation may split.', 'bytes')}
          {n('blueprint.str_accumulator_max_len', 'Split a sentence after', 'When no punctuation arrives.', 'bytes')}
          {n('blueprint.tts_max_segment_chars', 'Longest text to speech request', 'At least the split length.', 'bytes')}
        </Group>
        <Group icon={<Gauge size={16} />} title="Semantic cache and memory">
          {n('blueprint.semantic_cache_threshold', 'Likeness for a prepared answer', 'Cosine, 0 to 1: a candidate for System 1.', '', { min: 0, max: 1, step: 0.01 })}
          {n('blueprint.embed_timeout_ms', 'Longest wait for an embedding', 'A slow lookup is a miss.')}
          {n('context.working_set_max_turns', 'Turns kept word for word', undefined, 'turns')}
          {n('context.recall_top_k', 'Earlier turns recalled', 'That match what the caller just said.', 'turns')}
          {n('context.compose_budget_tokens', 'Prompt budget', undefined, 'tokens')}
          {n('context.summary_target_chars', 'Summary length', undefined, 'chars')}
        </Group>
        <Group icon={<ShieldCheck size={16} />} title="Recovering from failures">
          {n('blueprint.retry_attempts', 'Retries per provider', 'For a passing failure.', '')}
          {n('blueprint.retry_backoff_ms', 'Pause between retries')}
          {n('blueprint.provider_cooldown_ms', 'A failed provider is skipped for')}
          {n('blueprint.max_consecutive_failures', 'Failed turns before giving up', 'After every retry and fallback.', '')}
          <Disclosure className="sm:col-span-2" title="Stage restarts and buffers (rarely changed)">
            <div className="grid gap-4 sm:grid-cols-2">
              {n('blueprint.max_stage_restarts', 'Restarts per stage', 'Within the window below.', '')}
              {n('blueprint.stage_restart_window_ms', 'Restart window')}
              {n('blueprint.text_queue_capacity', 'Sentences buffered (LLM → TTS)', undefined, '', { min: 1 })}
              {n('blueprint.audio_out_queue_capacity', 'Sentences buffered (TTS → playback)', undefined, '', { min: 1 })}
              {n('blueprint.output_chunk_duration_ms', 'Output chunk', 'Small chunks silence VESPER quickly on an interruption.', 'ms', { min: 5 })}
              {n('blueprint.asr_chunk_duration_ms', 'Longest speech segment', 'Then it is sent to STT anyway.', 'ms', { min: 1000 })}
            </div>
          </Disclosure>
        </Group>
      </div>
    </>
  );
}
