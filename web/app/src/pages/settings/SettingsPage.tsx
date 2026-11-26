import { Brain, Cpu, FlowArrow, Gauge, Info, Phone, Robot, Scroll, UserSound, UsersThree, Wrench } from '@phosphor-icons/react';
import { useEffect, type ReactNode } from 'react';
import { Button, Select, cn } from '../../components/ui';
import { navigate } from '../../lib/router';
import { changedSections, draft, useSettings } from './draft';
import { Waiting } from './parts';
import AboutSection from './sections/About';
import AgentsSection from './sections/agents/AgentsSection';
import InteropSection from './sections/Interop';
import FlowsSection from './sections/Flows';
import LearningSection from './sections/Learning';
import ModelsSection from './sections/Models';
import PhoneSection from './sections/Phone';
import PipelineSection from './sections/Pipeline';
import PromptsSection from './sections/Prompts';
import ToolsSection from './sections/Tools';
import VoicesSection from './sections/Voices';

export interface SectionProps {
  /** The rest of the address after the section (a tab, a flow's name). */
  parts: string[];
}

const SECTIONS: { id: string; title: string; icon: ReactNode; about: string; Component: (p: SectionProps) => ReactNode }[] = [
  { id: 'voices', title: 'Voices', icon: <UserSound size={16} />, about: 'Your voice, VESPER’s voice, fillers', Component: VoicesSection },
  { id: 'agents', title: 'Agents', icon: <UsersThree size={16} />, about: 'Each agent’s prompt, voice, models, flow and tools', Component: AgentsSection },
  { id: 'models', title: 'Models & secrets', icon: <Cpu size={16} />, about: 'Which model does each task', Component: ModelsSection },
  { id: 'prompts', title: 'Prompts', icon: <Scroll size={16} />, about: 'System prompt and variables', Component: PromptsSection },
  { id: 'tools', title: 'Tools', icon: <Wrench size={16} />, about: 'API, code and MCP tools; the tool agent', Component: ToolsSection },
  { id: 'flow', title: 'Call flows', icon: <FlowArrow size={16} />, about: 'What calls follow, step by step', Component: FlowsSection },
  { id: 'pipeline', title: 'Pipeline', icon: <Gauge size={16} />, about: 'Timing, listening, cache', Component: PipelineSection },
  { id: 'interop', title: 'Agent access', icon: <Robot size={16} />, about: 'Other agents using VESPER (MCP, A2A)', Component: InteropSection },
  { id: 'phone', title: 'Phone', icon: <Phone size={16} />, about: 'Phone calls through Twilio', Component: PhoneSection },
  { id: 'learning', title: 'Learning', icon: <Brain size={16} />, about: 'What VESPER learns from calls', Component: LearningSection },
  { id: 'about', title: 'About', icon: <Info size={16} />, about: 'Connection and WebRTC', Component: AboutSection },
];

/** Where an unsaved change is, in words. */
const CHANGE_WORDS: Record<string, string> = {
  blueprint: 'Pipeline',
  vad: 'Listening',
  stt: 'Speech to text',
  judge: 'System 1',
  llm: 'LLM',
  tts: 'VESPER’s voice',
  cache: 'Embeddings',
  context: 'Prompts',
  fillers: 'Fillers',
  tools: 'Tools',
  mcp_servers: 'MCP servers',
  modules: 'Modules',
  flows: 'Call flows',
  insight: 'Learning',
  interop: 'Agent access',
  telephony: 'Phone',
  agents: 'Agents',
  provider_edits: 'Secrets',
  voice_info: 'Voices',
};

/** Settings: a rail of sections (a select on a phone), the section, and a save bar for unsaved changes. */
export default function SettingsPage({ parts }: { parts: string[] }) {
  const [first, ...rest] = parts;
  const section = SECTIONS.find((s) => s.id === first) ?? SECTIONS[0];
  const { base, cfg, saving } = useSettings();
  const changed = changedSections(base, cfg);
  const dirty = changed.length > 0;
  // The flow editor shows its own Save while a flow is open.
  const editorOpen = section.id === 'flow' && rest.length > 0;

  useEffect(() => {
    if (!dirty) return;
    const warn = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = '';
    };
    const keys = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        draft.save();
      }
    };
    addEventListener('beforeunload', warn);
    addEventListener('keydown', keys);
    return () => {
      removeEventListener('beforeunload', warn);
      removeEventListener('keydown', keys);
    };
  }, [dirty]);

  const go = (id: string) => navigate('settings', [id]);
  const Body = section.Component;
  return (
    <div className="flex flex-col gap-4 lg:flex-row lg:items-start lg:gap-6">
      <nav aria-label="Settings sections" className="lg:sticky lg:top-[72px] lg:w-56 lg:shrink-0">
        <div className="lg:hidden">
          <label htmlFor="settings-section" className="sr-only">
            Settings section
          </label>
          <Select id="settings-section" value={section.id} onChange={(e) => go(e.target.value)}>
            {SECTIONS.map((s) => (
              <option key={s.id} value={s.id}>
                {s.title}
              </option>
            ))}
          </Select>
        </div>
        <ul className="hidden gap-0.5 lg:grid">
          {SECTIONS.map((s) => (
            <li key={s.id}>
              <button
                type="button"
                onClick={() => go(s.id)}
                aria-current={s.id === section.id ? 'page' : undefined}
                title={s.about}
                className={cn(
                  'flex h-9 w-full items-center gap-2.5 rounded-xl px-3 text-left text-[13px] font-medium transition-colors duration-150',
                  s.id === section.id ? 'bg-surface text-ink shadow-[0_0_0_1px_var(--hairline)]' : 'text-muted hover:bg-surface-2 hover:text-ink',
                )}
              >
                <span className={s.id === section.id ? 'text-accent' : undefined}>{s.icon}</span>
                {s.title}
              </button>
            </li>
          ))}
        </ul>
      </nav>
      <div className={cn('min-w-0 flex-1 [&_.grid>*]:min-w-0', dirty && !editorOpen && 'pb-20')}>{!cfg ? <Waiting /> : <Body parts={rest} />}</div>
      {dirty && !editorOpen && (
        <div role="region" aria-label="Unsaved changes" className="animate-in fixed bottom-4 left-1/2 z-40 flex w-[min(640px,calc(100%-32px))] -translate-x-1/2 items-center gap-2 rounded-full border border-hairline bg-surface py-1.5 pl-4 pr-1.5 shadow-[0_2px_6px_rgba(12,10,9,0.12),0_14px_36px_rgba(12,10,9,0.18)]">
          <span className="size-2 shrink-0 rounded-full bg-warn" aria-hidden />
          <p className="min-w-0 flex-1 truncate text-[13px] text-ink-2" title={changed.map((c) => CHANGE_WORDS[c] ?? c).join(', ')}>
            <b className="font-medium">Unsaved changes</b>
            <span className="hidden text-muted sm:inline"> · {changed.map((c) => CHANGE_WORDS[c] ?? c).join(', ')}</span>
          </p>
          <Button variant="ghost" size="sm" onClick={() => draft.discard()} disabled={saving}>
            Discard
          </Button>
          <Button variant="ink" size="sm" onClick={() => draft.save()} loading={saving} title="Save (Ctrl+S). It applies from the next call">
            {saving ? 'Saving…' : 'Save'}
          </Button>
        </div>
      )}
    </div>
  );
}
