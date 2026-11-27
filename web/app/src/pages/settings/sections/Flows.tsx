// Call flows: the grid of flows, and the editor for one (Settings → Call flows,
// #settings/flow/<name>; `example` is the built-in one).

import { Plus } from '@phosphor-icons/react';
import { Button } from '../../../components/ui';
import FlowEditor from '../../../features/flows/FlowEditor';
import FlowGrid from '../../../features/flows/FlowGrid';
import { clone, flowNormal, flowRoom, flowSeed, flowTidy } from '../../../features/flows/model';
import { setFlowPick, useFlowPick } from '../../../features/flows/flowPick';
import { connection } from '../../../lib/connection';
import { navigate } from '../../../lib/router';
import { changedSections, draft, useSettings } from '../draft';
import { SectionHead } from '../parts';
import type { SectionProps } from '../SettingsPage';

export default function FlowsSection({ parts }: SectionProps) {
  const { base, cfg, saving } = useSettings();
  const pick = useFlowPick();
  const example = base.flow_example ? flowRoom(flowNormal(clone(base.flow_example))) : null;
  const mine: any[] = cfg.flows;
  const tools = cfg.tools;
  const saved = [base.flow_example?.name, ...(base.flows || []).map((f: any) => f.name)].filter(Boolean);
  const open = parts[0];
  const show = (name: string | null) => navigate('settings', name === null ? ['flow'] : ['flow', name]);
  const taken = (name: string) => name === example?.name || mine.some((f) => f.name === name);
  const add = (base: string, def: any) => {
    let name = base;
    let i = 2;
    while (taken(name)) name = `${base} ${i++}`;
    draft.edit((c) => c.flows.push(flowTidy({ ...def, name })));
    show(name);
  };
  const use = (name: string) => {
    setFlowPick(name);
    connection.notify(name ? `Calls now follow ${name}` : 'Calls are open conversations', 'success');
  };

  if (open) {
    const index = mine.findIndex((f) => f.name === open);
    const locked = index < 0;
    const def = locked ? example : flowNormal(clone(mine[index]));
    if (!def)
      return (
        <div className="grid justify-items-start gap-3">
          <SectionHead title="Call flows">{`There is no flow named ${open}.`}</SectionHead>
          <Button onClick={() => show(null)}>All flows</Button>
        </div>
      );
    const dirty = changedSections(base, cfg).length > 0;
    return (
      <div className="h-[calc(100dvh-140px)] min-h-[520px]">
        <FlowEditor
          key={locked ? 'example' : `mine-${index}`}
          def={def}
          locked={locked}
          tools={tools}
          settings={{ cfg, base }}
          dirty={dirty}
          saving={saving}
          inUse={pick === def.name}
          saved={saved.includes(def.name)}
          onUse={() => use(def.name)}
          onChange={(d) => draft.edit((c) => (c.flows[index] = d))}
          onSave={() => draft.save()}
          onDiscard={() => draft.discard()}
          onBack={() => show(null)}
          onDuplicate={() => add('My flow', clone(base.flow_example))}
          onRename={(to) => {
            if (taken(to)) return false;
            const was = def.name;
            draft.edit((c) => (c.flows[index].name = to));
            if (pick === was) setFlowPick(to);
            navigate('settings', ['flow', to], true);
            return true;
          }}
          onDelete={() => {
            draft.edit((c) => c.flows.splice(index, 1));
            if (pick === def.name) setFlowPick('');
            show(null);
            connection.notify('Flow deleted. Save to keep it, or discard');
          }}
        />
      </div>
    );
  }
  return (
    <>
      <SectionHead
        title="Call flows"
        actions={
          <Button variant="primary" icon={<Plus size={14} />} onClick={() => add('New flow', flowSeed())}>
            New flow
          </Button>
        }
      >
        Choose what calls follow. Open a flow to see its steps; open conversation lets VESPER just talk.
      </SectionHead>
      <FlowGrid example={example} flows={mine} saved={saved} tools={tools} pick={pick} onOpen={(name) => show(name ?? 'example')} onNew={() => add('New flow', flowSeed())} onUse={use} />
    </>
  );
}
