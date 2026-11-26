// Prompts: the system prompt and the session instruction as templates
// (@variables and modules coloured, suggested and checked), the variables with
// their kinds, and the modules (classic promptsForm, varsEditor, ModuleCard).

import { ArrowCounterClockwise, BracketsCurly, LockSimple, Plus, Scroll, SpeakerHigh, Trash } from '@phosphor-icons/react';
import { useMemo, useState } from 'react';
import { Button, Card, CardBody, IconButton, Input, Segmented, Select, Textarea } from '../../../components/ui';
import type { AtItem } from '../../../features/flows/at';
import { TemplateBox } from '../../../features/template/TemplateBox';
import { VAR_BLANK, VAR_KINDS, tplScope, type TplScope } from '../../../features/template/members';
import { ModulesCard, ValueField } from '../ModulesCard';
import { draft, useSettings } from '../draft';
import { modelsOf } from '../models';
import { CardHeader, ResetButton, SectionHead } from '../parts';

/** The variables a prompt may name: vesperd's own, then the user's. */
export function promptVars(base: any, cfg: any): { items: AtItem[]; known: Set<string> } {
  const own = (cfg.context.variables || []).filter((v: any) => v.name);
  const items: AtItem[] = [...(base.variables || []).map((v: any) => ({ name: v.name, about: v.about })), ...own.map((v: any) => ({ name: v.name, about: (v.value || '').slice(0, 70) || 'Your variable' }))];
  return { items, known: new Set(items.map((x) => x.name)) };
}

export default function PromptsSection() {
  const { base, cfg } = useSettings();
  const vars = cfg.context.variables;
  const scope = useMemo(() => tplScope(base, vars), [base, vars]);
  return (
    <>
      <SectionHead title="Prompts">
        What VESPER is told before every call. Type <code className="font-mono text-ink-2">@</code> for variables and modules (@voice, @tts, @llm, @stt, @judge, @flow, @tools, @now), and a <code className="font-mono text-ink-2">.</code> after one for its fields and methods. Conditions go in braces: <code className="font-mono text-ink-2">{'{@flow ? @flow.guide : …}'}</code>; lists: <code className="font-mono text-ink-2">{'@menu.for_each(i, item){ @item, }'}</code>.
      </SectionHead>
      <div className="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <div className="grid content-start gap-4">
          <Card>
            <CardHeader icon={<Scroll size={16} />} title="System prompt" actions={<ResetButton path="context.system_instruction" />} />
            <CardBody>
              <TemplateBox label="The system prompt" rows={22} value={cfg.context.system_instruction} onChange={(v) => draft.setAt('context.system_instruction', v)} scope={scope} hint="Modules and @context are filled in for each call." />
            </CardBody>
          </Card>
          <Card>
            <CardHeader icon={<Scroll size={16} />} title="Session instruction" subtitle="What this kind of call is for (as @session)." actions={<ResetButton path="context.session_instruction" />} />
            <CardBody>
              <TemplateBox label="Session instruction" rows={4} value={cfg.context.session_instruction} onChange={(v) => draft.setAt('context.session_instruction', v)} scope={scope} placeholder="e.g. You answer calls for Acme’s support line." />
            </CardBody>
          </Card>
        </div>
        <Variables scope={scope} />
      </div>
      <div className="mt-4">
        <ModulesCard base={base} cfg={cfg} scope={scope} />
      </div>
    </>
  );
}

function Variables({ scope }: { scope: TplScope }) {
  const { base, cfg } = useSettings();
  const offered = modelsOf(base, cfg, 'tts').map((m) => m.id);
  const models: string[] = (base.tts_guides || []).map((g: any) => g.model).filter((m: string) => offered.includes(m) || m === cfg.tts.model);
  const [picked, setPicked] = useState<string | null>(null);
  const model = picked && models.includes(picked) ? picked : models.includes(cfg.tts.model) ? cfg.tts.model : models[0];
  const auto = (m: string) => (base.tts_guides || []).find((g: any) => g.model === m)?.guide ?? '';
  const guide = model ? (cfg.tts.guides[model] ?? auto(model)) : '';
  const vars: any[] = cfg.context.variables;
  return (
    <Card className="content-start self-start">
      <CardHeader
        icon={<BracketsCurly size={16} />}
        title="Variables"
        actions={
          <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => draft.edit((c) => c.context.variables.push({ name: '', kind: 'text', value: '' }))}>
            New variable
          </Button>
        }
      />
      <CardBody className="grid gap-3">
        <div className="grid gap-2 rounded-xl border border-hairline p-3">
          <div className="flex items-center gap-2">
            <span className="grid size-7 place-items-center rounded-lg bg-accent-soft text-accent">
              <SpeakerHigh size={14} />
            </span>
            <div className="min-w-0 flex-1">
              <code className="font-mono text-[13px] text-ink">@tts_guide</code>
              <p className="text-xs text-muted">How to write for each voice</p>
            </div>
            <LockSimple size={14} className="text-muted" aria-label="Built in: can’t be deleted" />
            {model && cfg.tts.guides[model] != null && <IconButton size="sm" label="Reset to default" icon={<ArrowCounterClockwise size={14} />} onClick={() => draft.edit((c) => delete c.tts.guides[model])} />}
          </div>
          {models.length > 0 && (
            <>
              {models.length > 1 && <Segmented size="sm" label="Voice model" value={model} onChange={setPicked} options={models.map((m) => ({ value: m, label: m + (m === cfg.tts.model ? ' · in use' : '') }))} className="max-w-full flex-wrap" />}
              <label htmlFor="guide-text" className="sr-only">{`How to write for ${model}`}</label>
              <Textarea
                id="guide-text"
                rows={12}
                spellCheck={false}
                className="font-mono text-[12.5px]"
                value={guide}
                onChange={(e) =>
                  draft.edit((c) => {
                    if (e.target.value === auto(model) || !e.target.value.trim()) delete c.tts.guides[model];
                    else c.tts.guides[model] = e.target.value;
                  })
                }
              />
            </>
          )}
        </div>
        {vars.map((v, i) => {
          const dup = v.name && vars.findIndex((o) => o.name === v.name) !== i;
          const builtIn = (base.variables || []).some((b: any) => b.name === v.name);
          const err = !v.name ? 'Give it a name' : dup ? 'Another variable has this name' : builtIn ? 'This name is built in' : null;
          return (
            <div key={i} className="grid gap-2 rounded-xl border border-hairline p-3">
              <div className="flex items-center gap-2">
                <span className="grid size-7 shrink-0 place-items-center rounded-lg bg-surface-2 text-muted">
                  <BracketsCurly size={14} />
                </span>
                <span className="font-mono text-sm text-muted">@</span>
                <Input
                  aria-label={`Variable ${i + 1} name`}
                  aria-invalid={err ? true : undefined}
                  placeholder="name"
                  spellCheck={false}
                  className="h-8 font-mono text-[13px]"
                  value={v.name}
                  onChange={(e) => draft.edit((c) => (c.context.variables[i].name = e.target.value.toLowerCase().replace(/[^a-z0-9_]/g, '')))}
                />
                <IconButton label={`Delete @${v.name || `variable ${i + 1}`}`} icon={<Trash size={14} />} onClick={() => draft.edit((c) => c.context.variables.splice(i, 1))} />
              </div>
              {err && <p className="text-xs text-error">{err}</p>}
              <div className="flex items-center gap-2 text-xs text-muted">
                <span className="min-w-0 flex-1 truncate">{`What @${v.name || 'name'} stands for`}</span>
                <Select
                  aria-label={`Kind of @${v.name || `variable ${i + 1}`}`}
                  className="h-8 w-auto text-[13px]"
                  value={v.kind || 'text'}
                  onChange={(e) =>
                    draft.edit((c) => {
                      const x = c.context.variables[i];
                      x.kind = e.target.value;
                      x.value = e.target.value === 'text' ? x.value : VAR_BLANK[e.target.value];
                    })
                  }
                >
                  {VAR_KINDS.map(([k, l]) => (
                    <option key={k} value={k}>
                      {l}
                    </option>
                  ))}
                </Select>
              </div>
              <ValueField kind={v.kind} label={`Value of @${v.name || `variable ${i + 1}`}`} value={v.value} scope={scope} onChange={(val) => draft.edit((c) => (c.context.variables[i].value = val))} />
            </div>
          );
        })}
        {!vars.length && <p className="text-xs text-muted">Your own variables: a name and the text it stands for, e.g. @company for your company’s name and what it does.</p>}
      </CardBody>
    </Card>
  );
}
