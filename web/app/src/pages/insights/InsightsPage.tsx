// The Insights page: what VESPER learned from its calls and how. Tabs
// (#insights/<tab>): the playbook it follows, proposals waiting for a
// person, the mind map of its decisions (#insights/graph/<decision id>),
// the reflection feed, and the background jobs doing the work.

import { Brain, BookOpenText, Graph, Queue, Tray } from '@phosphor-icons/react';
import { Badge, Tabs } from '../../components/ui';
import { useTopic } from '../../lib/connection';
import { navigate } from '../../lib/router';
import { JobsTab } from './JobsTab';
import { MindMapTab } from './MindMapTab';
import { PlaybookTab } from './PlaybookTab';
import { ProposalsTab } from './ProposalsTab';
import { ReflectionsTab } from './ReflectionsTab';

export const TABS = ['playbook', 'proposals', 'graph', 'reflections', 'jobs'] as const;
export type InsightTab = (typeof TABS)[number];

export function tabOf(parts: string[]): InsightTab {
  const t = parts[0] as InsightTab;
  return TABS.includes(t) ? t : 'playbook';
}

export default function InsightsPage({ parts }: { parts: string[] }) {
  const tab = tabOf(parts);
  const summary = useTopic<{ proposals?: number }>('insight_summary');
  const jobs = useTopic<{ by_status?: Record<string, number> }>('jobs');
  const waiting = (jobs?.by_status?.queued ?? 0) + (jobs?.by_status?.running ?? 0);
  const dead = jobs?.by_status?.dead ?? 0;
  const go = (t: InsightTab) => navigate('insights', [t]);
  return (
    <div className="grid grid-cols-1 gap-4">
      <div>
        <h1 className="font-display text-3xl font-light tracking-tight text-ink">Insights</h1>
        <p className="mt-0.5 text-xs text-muted">What VESPER learns from its calls: after each call is analysed, a reflection decides what to do differently, keeps the reasons, and checks in later calls whether it helped.</p>
      </div>
      <Tabs<InsightTab>
        label="Insight views"
        value={tab}
        onChange={go}
        items={[
          { id: 'playbook', label: 'Playbook', icon: <BookOpenText size={15} /> },
          { id: 'proposals', label: 'Proposals', icon: <Tray size={15} />, badge: summary?.proposals ? <Badge tone="accent" className="h-5 px-1.5">{summary.proposals}</Badge> : undefined },
          { id: 'graph', label: 'Mind map', icon: <Graph size={15} /> },
          { id: 'reflections', label: 'Reflections', icon: <Brain size={15} /> },
          { id: 'jobs', label: 'Jobs', icon: <Queue size={15} />, badge: dead ? <Badge tone="error" className="h-5 px-1.5">{dead}</Badge> : waiting ? <Badge tone="info" className="h-5 px-1.5">{waiting}</Badge> : undefined },
        ]}
      />
      <div role="tabpanel" aria-label={tab}>
        {tab === 'playbook' && <PlaybookTab />}
        {tab === 'proposals' && <ProposalsTab />}
        {tab === 'graph' && <MindMapTab focus={parts[1]} onFocus={(id) => navigate('insights', id ? ['graph', id] : ['graph'], true)} />}
        {tab === 'reflections' && <ReflectionsTab />}
        {tab === 'jobs' && <JobsTab />}
      </div>
    </div>
  );
}
