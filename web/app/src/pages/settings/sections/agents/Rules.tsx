// An agent's rules for one task: the model it uses, then the ones tried in turn
// when the one before fails. Each is a provider, one of its keys, a model, and
// for speaking a voice (classic rulesHtml, ruleSet).

import { CaretDown, CaretUp, Plus, X } from '@phosphor-icons/react';
import type { ReactNode } from 'react';
import { Button, Card, CardBody, IconButton, Select } from '../../../../components/ui';
import { useSettings } from '../../draft';
import { providerOf, secretTitle } from '../../models';
import { CardHeader } from '../../parts';
import { agentRules, modelVoices, ruleAdd, ruleModels, ruleMove, ruleProblem, ruleRemove, ruleSet, taskProviders, voiceName, type Agent, type AgentTask, type Rule } from './model';
import { editAgent } from './shared';

/** The rules card for one task of agent `i`. `children`: more below the list (the languages, for hearing). */
export function Rules({ i, a, task, title, about, icon, children }: { i: number; a: Agent; task: AgentTask; title: string; about: string; icon?: ReactNode; children?: ReactNode }) {
  const { base, cfg } = useSettings();
  const rules = agentRules(base, a, task);
  const provs = taskProviders(base, cfg, task);
  const own = !!a.routes?.[task]?.length;
  const noVoices = task === 'tts' && rules.some((r) => !modelVoices(base, cfg, r.provider, r.model).length);
  return (
    <Card>
      <CardHeader icon={icon} title={title} subtitle={own ? about : `${about} Now the account’s pick (Settings → Models) until you change it.`} />
      <CardBody className="grid gap-3">
        {rules.length ? (
          <ol className="grid gap-2" aria-label={`${title}: models in order`}>
            {rules.map((r, n) => (
              <RuleRow key={n} i={i} task={task} n={n} r={r} count={rules.length} />
            ))}
          </ol>
        ) : (
          <p className="text-xs text-muted">No model for this yet: add one in Settings → Models.</p>
        )}
        {noVoices && <p className="text-xs text-muted">Add voices to a model in Settings → Models, under its provider’s Text to speech tab.</p>}
        <div>
          <Button size="sm" icon={<Plus size={14} />} disabled={!provs.length} title={provs.length ? undefined : 'No provider with a key serves this yet'} onClick={() => editAgent(i, (x, c) => ruleAdd(base, c, x, task))}>
            {rules.length ? 'Add a fallback' : 'Add a model'}
          </Button>
        </div>
        {children}
      </CardBody>
    </Card>
  );
}

function RuleRow({ i, task, n, r, count }: { i: number; task: AgentTask; n: number; r: Rule; count: number }) {
  const { base, cfg } = useSettings();
  const set = (field: keyof Rule, value: string) => editAgent(i, (x, c) => ruleSet(base, c, x, task, n, field, value));
  const keys: string[] = providerOf(base, r.provider)?.keys ?? [];
  const provs = [...new Set([...taskProviders(base, cfg, task), r.provider].filter(Boolean))];
  const models = ruleModels(base, cfg, task, r.provider);
  const voices = task === 'tts' ? modelVoices(base, cfg, r.provider, r.model) : [];
  const problem = ruleProblem(base, task, r);
  const place = n ? `Fallback ${n}` : 'Main';
  return (
    <li className="grid gap-2 rounded-xl border border-hairline p-2.5">
      <div className="flex flex-wrap items-end gap-2">
        <span className="grid size-7 shrink-0 place-items-center self-center rounded-full bg-surface-2 text-xs font-semibold text-ink-2" title={place} aria-label={place}>
          {n + 1}
        </span>
        <Pick label="Provider" value={r.provider} onChange={(v) => set('provider', v)} options={provs.map((p) => [p, secretTitle(p)])} />
        {keys.length > 0 && <Pick label="Key" value={r.key ?? ''} onChange={(v) => set('key', v)} options={[['', 'Main'], ...keys.map((k): [string, string] => [k, k]), ...(r.key && !keys.includes(r.key) ? [[r.key, r.key] as [string, string]] : [])]} />}
        <Pick label="Model" grow value={r.model} onChange={(v) => set('model', v)} options={[...models.map((m): [string, string] => [m.id, m.name || m.id]), ...(r.model && !models.some((m) => m.id === r.model) ? [[r.model, r.model] as [string, string]] : []), ...(!r.model ? [['', 'Choose a model'] as [string, string]] : [])]} />
        {task === 'tts' && (
          <Pick
            label="Voice"
            grow
            value={r.voice}
            onChange={(v) => set('voice', v)}
            options={[...(!r.voice ? [['', voices.length ? 'Choose a voice' : 'No voices yet'] as [string, string]] : []), ...[...voices, ...(r.voice && !voices.includes(r.voice) ? [r.voice] : [])].map((v): [string, string] => [v, voiceName(cfg, r.provider, v)])]}
          />
        )}
        <span className="ml-auto flex shrink-0 items-center">
          <IconButton size="sm" label={`Move ${place.toLowerCase()} up`} icon={<CaretUp size={14} />} disabled={!n} onClick={() => editAgent(i, (x) => ruleMove(base, x, task, n, n - 1))} />
          <IconButton size="sm" label={`Move ${place.toLowerCase()} down`} icon={<CaretDown size={14} />} disabled={n === count - 1} onClick={() => editAgent(i, (x) => ruleMove(base, x, task, n, n + 1))} />
          <IconButton size="sm" label={`Remove ${place.toLowerCase()}`} icon={<X size={14} />} disabled={count < 2} onClick={() => editAgent(i, (x) => ruleRemove(base, x, task, n))} />
        </span>
      </div>
      {problem && (
        <p className="text-xs text-error" role="alert">
          {problem}
        </p>
      )}
    </li>
  );
}

/** A small labelled select. */
function Pick({ label, value, onChange, options, grow }: { label: string; value: string; onChange: (v: string) => void; options: [string, string][]; grow?: boolean }) {
  return (
    <label className={grow ? 'grid min-w-40 flex-1 gap-1' : 'grid min-w-28 gap-1'}>
      <span className="text-[11px] font-medium uppercase tracking-wide text-muted">{label}</span>
      <Select value={value} onChange={(e) => onChange(e.target.value)} className="h-8 text-[13px]">
        {options.map(([v, t]) => (
          <option key={v} value={v}>
            {t}
          </option>
        ))}
      </Select>
    </label>
  );
}
