// An agent's System prompt tab: the LLM that writes its answers, its system
// prompt, and its own variables (classic agentDetail's prompt tab, promptsForm).

import { BracketsCurly, Brain, Plus, Scroll, Trash } from '@phosphor-icons/react';
import { Button, Card, CardBody, IconButton, Input, Textarea } from '../../../../components/ui';
import { PromptBox } from '../../../../features/flows/PromptBox';
import { useSettings } from '../../draft';
import { CardHeader } from '../../parts';
import type { Agent } from './model';
import { Rules } from './Rules';
import { AgentReset, agentVars, editAgent } from './shared';

/** The model, the system prompt and the variables of agent `i`. */
export function PromptTab({ i, a }: { i: number; a: Agent }) {
  const { base } = useSettings();
  const { items, known } = agentVars(base, a);
  return (
    <div className="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
      <div className="grid content-start gap-4">
        <Rules i={i} a={a} task="llm" icon={<Brain size={16} />} title="Model" about="The LLM that writes every answer, then the ones tried when it fails." />
        <Card>
          <CardHeader icon={<Scroll size={16} />} title="System prompt" actions={<AgentReset i={i} rel="system_instruction" />} />
          <CardBody>
            <PromptBox label="Its system prompt" rows={18} value={a.system_instruction} onChange={(v) => editAgent(i, (x) => (x.system_instruction = v))} items={items} known={known} hint="Type @ for a variable. @tts_guide, @tools and @context are filled in for each call." />
          </CardBody>
        </Card>
      </div>
      <Variables i={i} a={a} />
    </div>
  );
}

function Variables({ i, a }: { i: number; a: Agent }) {
  const { base } = useSettings();
  const vars = a.variables || [];
  return (
    <Card className="content-start self-start">
      <CardHeader
        icon={<BracketsCurly size={16} />}
        title="Variables"
        subtitle="Its own: a name and the text it stands for."
        actions={
          <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => editAgent(i, (x) => (x.variables ??= []).push({ name: '', kind: '', value: '' }))}>
            New variable
          </Button>
        }
      />
      <CardBody className="grid gap-3">
        {vars.map((v, n) => {
          const dup = v.name && vars.findIndex((o) => o.name === v.name) !== n;
          const builtIn = (base.variables || []).some((b: any) => b.name === v.name);
          const err = !v.name ? 'Give it a name' : dup ? 'Another variable has this name' : builtIn ? 'This name is built in' : null;
          return (
            <div key={n} className="grid gap-2 rounded-xl border border-hairline p-3">
              <div className="flex items-center gap-2">
                <span className="font-mono text-sm text-muted">@</span>
                <Input
                  aria-label={`Variable ${n + 1} name`}
                  aria-invalid={err ? true : undefined}
                  placeholder="name"
                  spellCheck={false}
                  className="h-8 font-mono text-[13px]"
                  value={v.name}
                  onChange={(e) => editAgent(i, (x) => (x.variables[n].name = e.target.value.toLowerCase().replace(/[^a-z0-9_]/g, '')))}
                />
                <IconButton label={`Delete @${v.name || `variable ${n + 1}`}`} icon={<Trash size={14} />} onClick={() => editAgent(i, (x) => x.variables.splice(n, 1))} />
              </div>
              {err && <p className="text-xs text-error">{err}</p>}
              <Textarea aria-label={`What @${v.name || 'name'} stands for`} rows={3} value={v.value} onChange={(e) => editAgent(i, (x) => (x.variables[n].value = e.target.value))} />
            </div>
          );
        })}
        {!vars.length && <p className="text-xs text-muted">None yet, e.g. @company for your company’s name and what it does.</p>}
      </CardBody>
    </Card>
  );
}
