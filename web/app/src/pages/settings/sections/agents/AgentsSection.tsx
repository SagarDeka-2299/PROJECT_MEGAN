// Settings → Agents: the list of agents (#settings/agents), and one agent with
// its tabs (#settings/agents/<id>/<tab>): prompt and variables, System 1,
// voice, flow and tools (classic page-agents, agentsDraw, agentDetail).

import { ArrowLeft, Copy, FlowArrow, Lightning, PhoneCall, Plus, Scroll, SpeakerHigh, Trash, WarningCircle, Wrench } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, Dialog, IconButton, Input, Tabs } from '../../../../components/ui';
import { connection } from '../../../../lib/connection';
import { navigate } from '../../../../lib/router';
import { agentChoices, pickAgent, usePickedAgent } from '../../../live/agents';
import { draft, useSettings } from '../../draft';
import { SectionHead } from '../../parts';
import type { SectionProps } from '../../SettingsPage';
import { AgentList } from './AgentList';
import { FlowTab } from './FlowTab';
import { addAgent, agentProblems, agentsOf, duplicateAgent, removeAgent, type Agent } from './model';
import { PromptTab } from './PromptTab';
import { SystemOneTab } from './SystemOneTab';
import { ToolsTab } from './ToolsTab';
import { VoiceTab } from './VoiceTab';
import { editAgent } from './shared';

const TABS = [
  { id: 'prompt', label: 'System prompt', icon: <Scroll size={14} /> },
  { id: 's1', label: 'System 1', icon: <Lightning size={14} /> },
  { id: 'voice', label: 'Voice', icon: <SpeakerHigh size={14} /> },
  { id: 'flow', label: 'Flow', icon: <FlowArrow size={14} /> },
  { id: 'tools', label: 'Tools', icon: <Wrench size={14} /> },
] as const;
type TabId = (typeof TABS)[number]['id'];

const show = (parts: string[], replace = false) => navigate('settings', ['agents', ...parts], replace);

export default function AgentsSection({ parts }: SectionProps) {
  const { base, cfg } = useSettings();
  const agents = agentsOf(cfg);
  const picked = usePickedAgent(agentChoices(base));
  const [id, tab] = parts;
  const make = () => {
    let made: Agent | null = null;
    draft.edit((c) => (made = addAgent(base, c)));
    if (made) show([(made as Agent).id]);
    connection.notify('New agent. Save to keep it');
  };

  if (id) {
    const i = agents.findIndex((a) => a.id === id);
    if (i < 0)
      return (
        <div className="grid justify-items-start gap-3">
          <SectionHead title="Agents">There is no agent with this id: it may have been deleted or not saved.</SectionHead>
          <Button onClick={() => show([])}>All agents</Button>
        </div>
      );
    return <AgentDetail i={i} a={agents[i]} tab={(TABS.some((t) => t.id === tab) ? tab : 'prompt') as TabId} picked={picked === id} />;
  }
  return (
    <>
      <SectionHead
        title="Agents"
        actions={
          <Button variant="primary" icon={<Plus size={14} />} onClick={make}>
            New agent
          </Button>
        }
      >
        Each agent has its own prompt, voice, models, flow and tools. Pick which one a call talks to on the Live page.
      </SectionHead>
      <AgentList agents={agents} picked={picked} onOpen={(x) => show([x])} onNew={make} />
    </>
  );
}

function AgentDetail({ i, a, tab, picked }: { i: number; a: Agent; tab: TabId; picked: boolean }) {
  const { base, cfg } = useSettings();
  const [asking, setAsking] = useState(false);
  const count = agentsOf(cfg).length;
  const saved = (base.agents || []).some((x: Agent) => x.id === a.id);
  const problems = agentProblems(base, cfg, a);
  const duplicate = () => {
    let made: Agent | null = null;
    draft.edit((c) => (made = duplicateAgent(c, a.id)));
    if (made) show([(made as Agent).id, tab]);
    connection.notify('Copied. Save to keep it');
  };
  const remove = () => {
    setAsking(false);
    draft.edit((c) => removeAgent(c, a.id));
    show([]);
    connection.notify(`${a.name || 'The agent'} deleted. Save to keep it, or discard`);
  };
  const Body = { prompt: PromptTab, s1: SystemOneTab, voice: VoiceTab, flow: FlowTab, tools: ToolsTab }[tab];
  return (
    <div className="grid gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <IconButton label="All agents" icon={<ArrowLeft size={16} />} onClick={() => show([])} />
        <Input
          aria-label="Agent name"
          aria-invalid={!a.name.trim() || undefined}
          maxLength={40}
          spellCheck={false}
          value={a.name}
          onChange={(e) => editAgent(i, (x) => (x.name = e.target.value))}
          className="h-10 min-w-0 flex-1 basis-48 font-display text-[22px] font-light"
        />
        <div className="flex flex-wrap items-center gap-2">
          {picked ? (
            <Badge tone="accent" icon={<PhoneCall size={14} />}>
              Calls talk to it
            </Badge>
          ) : (
            <Button
              size="sm"
              variant="primary"
              icon={<PhoneCall size={14} />}
              disabled={!saved}
              title={saved ? 'Calls from this browser talk to this agent' : 'Save it first'}
              onClick={() => {
                pickAgent(a.id);
                connection.notify(`Calls talk to ${a.name}`, 'success');
              }}
            >
              Use for calls
            </Button>
          )}
          <Button size="sm" icon={<Copy size={14} />} onClick={duplicate}>
            Duplicate
          </Button>
          {count > 1 && (
            <Button size="sm" icon={<Trash size={14} />} onClick={() => setAsking(true)}>
              Delete
            </Button>
          )}
        </div>
      </div>
      {problems.length > 0 && (
        <div role="alert" className="flex gap-2 rounded-xl border border-hairline bg-[color-mix(in_srgb,var(--error)_8%,var(--surface))] p-3 text-[13px] text-ink-2">
          <WarningCircle size={16} className="mt-0.5 shrink-0 text-error" aria-hidden />
          <div className="min-w-0">
            <p className="font-medium">vesperd won’t save this agent until these are fixed:</p>
            <ul className="mt-1 list-disc pl-4 text-xs text-muted">
              {problems.map((p) => (
                <li key={p}>{p}</li>
              ))}
            </ul>
          </div>
        </div>
      )}
      <Tabs label="Agent settings" value={tab} onChange={(t) => show([a.id, t], true)} items={TABS.map((t) => ({ id: t.id, label: t.label, icon: t.icon }))} />
      <div role="tabpanel" aria-label={TABS.find((t) => t.id === tab)?.label}>
        <Body i={i} a={a} />
      </div>
      <Dialog
        open={asking}
        onClose={() => setAsking(false)}
        title={`Delete ${a.name || 'this agent'}?`}
        footer={
          <>
            <Button variant="ghost" onClick={() => setAsking(false)}>
              Cancel
            </Button>
            <Button variant="danger" icon={<Trash size={14} />} onClick={remove}>
              Delete
            </Button>
          </>
        }
      >
        <p className="text-sm text-body">Its past calls stay in History. Nothing changes until you save.</p>
      </Dialog>
    </div>
  );
}
