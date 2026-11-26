// Tools: what VESPER can use during a reply — API endpoints, TypeScript code,
// MCP servers' tools and other agents (A2A) — the tool-making agent, and how a
// coding agent makes tools over MCP (classic ToolsApp). The address says where:
// tools · tools/agent · tools/peers · tools/tool/<i>[/tests] · tools/server/<i>.

import { Robot, Sparkle, Wrench } from '@phosphor-icons/react';
import { useEffect } from 'react';
import { Tabs } from '../../../components/ui';
import { useConnection } from '../../../lib/connection';
import { navigate } from '../../../lib/router';
import { useSettings } from '../draft';
import { SectionHead } from '../parts';
import type { SectionProps } from '../SettingsPage';
import { AgentChat } from './tools/AgentChat';
import { CodingAgent } from './tools/CodingAgent';
import { Peers } from './tools/Peers';
import { ServerPage } from './tools/ServerPage';
import { tools } from './tools/store';
import { ToolPage } from './tools/ToolPage';
import { ToolsGrid } from './tools/ToolsGrid';

export { peerErrors, schemaError, serverErrors, toolErrors } from './tools/model';

type Tab = 'tools' | 'agent' | 'peers';

export default function ToolsSection({ parts = [] }: Partial<SectionProps>) {
  const { cfg } = useSettings();
  const connected = useConnection((s) => s.status === 'connected');
  useEffect(() => {
    if (connected) void tools.loadTests();
  }, [connected]);
  const go = (p: string[]) => navigate('settings', ['tools', ...p]);
  const [first, second, third] = parts;
  const i = Number(second);
  if (first === 'tool' && cfg.tools[i]) return <ToolPage key={i} cfg={cfg} i={i} tab={third === 'tests' ? 'tests' : 'setup'} go={go} />;
  if (first === 'server' && cfg.mcp_servers?.[i]) return <ServerPage key={i} cfg={cfg} i={i} go={go} />;
  const tab: Tab = first === 'agent' || first === 'peers' ? first : 'tools';
  return (
    <>
      <SectionHead title="Tools">What VESPER can do during a call. Every tool here can be called by the LLM and by call flows.</SectionHead>
      <Tabs
        label="Tools"
        className="mb-4"
        value={tab}
        onChange={(v) => go(v === 'tools' ? [] : [v])}
        items={[
          { id: 'tools', label: 'Tools', icon: <Wrench size={14} /> },
          { id: 'agent', label: 'Tool agent', icon: <Sparkle size={14} /> },
          { id: 'peers', label: 'Agents to ask', icon: <Robot size={14} /> },
        ]}
      />
      {tab === 'tools' && <ToolsGrid cfg={cfg} go={go} />}
      {tab === 'agent' && (
        <div className="grid gap-4">
          <AgentChat />
          <CodingAgent cfg={cfg} />
        </div>
      )}
      {tab === 'peers' && <Peers cfg={cfg} />}
    </>
  );
}
