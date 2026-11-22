// Learning: what VESPER learns from its calls (`[insight]`): analysis,
// reflection and the playbook, and which models do the thinking.

import { ArrowRight, Brain, Lightbulb } from '@phosphor-icons/react';
import { Button, Card, CardBody, Field, Segmented, Select, Switch } from '../../../components/ui';
import { navigate } from '../../../lib/router';
import { draft, useSettings } from '../draft';
import { modelsOf, providerOf, secretTitle, type ModelKind } from '../models';
import { CardHeader, Labelled, NumberSetting, SectionHead } from '../parts';

const REFLECT = [
  { value: 'auto', label: 'Auto', hint: 'New notes are followed from the next call' },
  { value: 'review', label: 'Review', hint: 'New notes wait for your approval on the Insights page' },
  { value: 'off', label: 'Off', hint: 'No reflection' },
];

/** A model override: empty means the task's own model (`fallbackKind`). */
function ModelOverride({ path, label, kinds, fallback }: { path: 'insight.system1' | 'insight.system2'; label: string; kinds: ModelKind[]; fallback: string }) {
  const { base, cfg } = useSettings();
  const cur = path === 'insight.system1' ? cfg.insight.system1 : cfg.insight.system2;
  const options = kinds.flatMap((k) => modelsOf(base, cfg, k)).filter((m, i, all) => providerOf(base, m.provider)?.ready && all.findIndex((o) => o.provider === m.provider && o.id === m.id) === i);
  const value = cur.provider ? `${cur.provider}|${cur.model}` : '';
  return (
    <Field label={<Labelled text={label} path={path} />} hint={`Empty: ${fallback}.`}>
      {(p) => (
        <Select
          {...p}
          value={value}
          onChange={(e) => {
            const [provider, ...rest] = e.target.value.split('|');
            draft.setAt(path, { provider: e.target.value ? provider : '', model: rest.join('|'), voice: '' });
          }}
        >
          <option value="">{`The same as ${fallback}`}</option>
          {options.map((m) => (
            <option key={`${m.provider}|${m.id}`} value={`${m.provider}|${m.id}`}>{`${m.name || m.id} · ${secretTitle(m.provider)}`}</option>
          ))}
          {value && !options.some((m) => `${m.provider}|${m.id}` === value) && <option value={value}>{`${cur.model} · ${secretTitle(cur.provider)}`}</option>}
        </Select>
      )}
    </Field>
  );
}

export default function LearningSection() {
  const { cfg } = useSettings();
  const i = cfg.insight;
  return (
    <>
      <SectionHead
        title="Learning"
        actions={
          <Button variant="ghost" icon={<ArrowRight size={14} />} onClick={() => navigate('insights')}>
            Open Insights
          </Button>
        }
      >
        Every finished call is analysed in the background — numbers, the caller’s mood line by line, a summary — then reflected on. The notes VESPER keeps form a playbook it follows in every call.
      </SectionHead>
      <div className="grid gap-4">
        <Card>
          <CardHeader icon={<Lightbulb size={16} />} title="Analysis and reflection" />
          <CardBody className="grid gap-4">
            <Switch checked={!!i.enabled} onChange={(v) => draft.setAt('insight.enabled', v)} label={<Labelled text="Analyse every call when it ends" path="insight.enabled" />} hint="Off: no analytics, moods or reflection for new calls." />
            <div className="grid gap-1.5">
              <Labelled text={<span className="text-[13px] font-medium text-ink-2">Reflect on calls</span>} path="insight.reflect" />
              <Segmented label="Reflect on calls" value={i.reflect} onChange={(v) => draft.setAt('insight.reflect', v)} options={REFLECT} />
              <p className="text-xs text-muted">{REFLECT.find((r) => r.value === i.reflect)?.hint}.</p>
            </div>
            <Switch checked={!!i.reflect_always} onChange={(v) => draft.setAt('insight.reflect_always', v)} label={<Labelled text="Reflect on every call" path="insight.reflect_always" />} hint="Off: only the calls System 1 picks as worth it (cheaper)." />
            <Switch checked={!!i.playbook} onChange={(v) => draft.setAt('insight.playbook', v)} label={<Labelled text="Put the playbook in the prompt" path="insight.playbook" />} hint="The active notes go into every call’s prompt." />
            <div className="max-w-xs">
              <NumberSetting path="insight.max_notes" label="Most notes in the playbook" hint="Then they are consolidated." unit="notes" min={3} max={50} />
            </div>
          </CardBody>
        </Card>
        <Card>
          <CardHeader icon={<Brain size={16} />} title="Models" subtitle="Pick from the models you have set up (Models & secrets)." />
          <CardBody className="grid gap-4 sm:grid-cols-2">
            <ModelOverride path="insight.system1" label="System 1: moods and triage" kinds={['judge', 'llm']} fallback="the turn judge (System 1)" />
            <ModelOverride path="insight.system2" label="System 2: analysis and reflection" kinds={['llm']} fallback="the LLM" />
          </CardBody>
        </Card>
      </div>
    </>
  );
}
