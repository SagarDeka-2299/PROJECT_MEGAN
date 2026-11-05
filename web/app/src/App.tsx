import { ChartLine, ClockCounterClockwise, Gear, Lightbulb, Monitor, Moon, SignOut, Sun, Waveform } from '@phosphor-icons/react';
import { useEffect, useState, type ReactNode } from 'react';
import { Badge, Toasts, cn } from './components/ui';
import { api } from './lib/api';
import { connection, useConnection } from './lib/connection';
import { navigate, useRoute, type Page } from './lib/router';
import { useTheme, type ThemeChoice } from './lib/theme';
import AnalyticsPage from './pages/analytics/AnalyticsPage';
import HistoryPage from './pages/history/HistoryPage';
import InsightsPage from './pages/insights/InsightsPage';
import LivePage from './pages/live/LivePage';
import SettingsPage from './pages/settings/SettingsPage';

const NAV: { page: Page; label: string; icon: ReactNode }[] = [
  { page: 'live', label: 'Live', icon: <Waveform size={16} /> },
  { page: 'history', label: 'History', icon: <ClockCounterClockwise size={16} /> },
  { page: 'analytics', label: 'Analytics', icon: <ChartLine size={16} /> },
  { page: 'insights', label: 'Insights', icon: <Lightbulb size={16} /> },
  { page: 'settings', label: 'Settings', icon: <Gear size={16} /> },
];

/** The app: header (brand, pages, connection, theme), the page, notices. */
export function App() {
  const route = useRoute();
  useEffect(() => {
    document.title = `VESPER · ${NAV.find((n) => n.page === route.page)?.label ?? ''}`;
  }, [route.page]);
  return (
    <div className="flex min-h-full flex-col">
      <Header page={route.page} />
      <main className="mx-auto w-full max-w-[1600px] flex-1 px-4 pb-8 pt-4 sm:px-6" id="main">
        {route.page === 'live' && <LivePage />}
        {route.page === 'history' && <HistoryPage parts={route.parts} />}
        {route.page === 'analytics' && <AnalyticsPage parts={route.parts} />}
        {route.page === 'insights' && <InsightsPage parts={route.parts} />}
        {route.page === 'settings' && <SettingsPage parts={route.parts} />}
      </main>
      <Toasts />
    </div>
  );
}

function Header({ page }: { page: Page }) {
  const call = useConnection((s) => s.call.active);
  const proposals = useConnection((s) => s.topics.insight_summary?.proposals as number | undefined);
  return (
    <header className="sticky top-0 z-40 border-b border-hairline bg-[color-mix(in_srgb,var(--canvas)_88%,transparent)] backdrop-blur">
      <div className="mx-auto flex h-14 max-w-[1600px] items-center gap-3 px-4 sm:px-6">
        <a href="#live" className="flex items-center gap-2 font-display text-xl font-light tracking-tight text-ink" aria-label="VESPER home">
          <Logo />
          <span className="hidden sm:inline">VESPER</span>
        </a>
        <nav aria-label="Pages" className="ml-2 flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
          {NAV.map((n) => (
            <button
              key={n.page}
              onClick={() => navigate(n.page)}
              aria-current={page === n.page ? 'page' : undefined}
              className={cn(
                'inline-flex h-9 items-center gap-1.5 whitespace-nowrap rounded-full px-3 text-[13px] font-medium transition-colors duration-150',
                page === n.page ? 'bg-ink-2 text-canvas' : 'text-muted hover:bg-surface-2 hover:text-ink',
              )}
            >
              {n.icon}
              <span className="hidden md:inline">{n.label}</span>
              {n.page === 'live' && call && <span className="live-dot size-1.5 rounded-full bg-success" aria-label="call in progress" />}
              {n.page === 'insights' && !!proposals && <span className="grid h-4 min-w-4 place-items-center rounded-full bg-accent px-1 text-[10px] text-accent-ink">{proposals}</span>}
            </button>
          ))}
        </nav>
        <ConnectionPill />
        <Backbone />
        <ThemeToggle />
        <Account />
      </div>
    </header>
  );
}

function Logo() {
  return (
    <svg width="26" height="26" viewBox="0 0 32 32" aria-hidden>
      <circle cx="16" cy="16" r="14" fill="var(--accent)" />
      <path d="M9 12l7 10 7-10" stroke="white" strokeWidth="3" fill="none" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** Shown only when it says something: trouble reaching vesperd, or a live call. */
function ConnectionPill() {
  const status = useConnection((s) => s.status);
  const call = useConnection((s) => s.call.active);
  if (status === 'connected' && !call) return null;
  if (status === 'connected') return <Badge tone="success" dot live>Live call</Badge>;
  return (
    <Badge tone={status === 'connecting' ? 'neutral' : 'error'} dot title="vesperd's remote door">
      {status === 'connecting' ? 'Connecting…' : 'Reconnecting…'}
    </Badge>
  );
}

/** Where vesperd is (not behind the portal, which decides that itself). */
function Backbone() {
  const portal = useConnection((s) => s.portal);
  const address = useConnection((s) => s.address);
  const [draft, setDraft] = useState(address);
  useEffect(() => setDraft(address), [address]);
  if (portal) return null;
  return (
    <input
      aria-label="vesperd address"
      title="vesperd's remote door (Enter to connect)"
      spellCheck={false}
      autoComplete="off"
      value={draft}
      onChange={(e) => setDraft(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter' && draft.trim()) connection.connect(draft.trim());
      }}
      className="hidden h-8 w-44 rounded-full border border-hairline bg-surface px-3 font-mono text-xs text-ink-2 focus:border-accent focus:outline-none lg:block"
    />
  );
}

function ThemeToggle() {
  const { choice, set } = useTheme();
  const next: Record<ThemeChoice, ThemeChoice> = { system: 'light', light: 'dark', dark: 'system' };
  const icon = choice === 'light' ? <Sun size={16} /> : choice === 'dark' ? <Moon size={16} /> : <Monitor size={16} />;
  return (
    <button onClick={() => set(next[choice])} aria-label={`Theme: ${choice} (switch to ${next[choice]})`} title={`Theme: ${choice}`} className="grid size-9 place-items-center rounded-full text-muted hover:bg-surface-2 hover:text-ink">
      {icon}
    </button>
  );
}

/** Behind the portal: who is signed in, and signing out. */
function Account() {
  const portal = useConnection((s) => s.portal);
  const [name, setName] = useState<string | null>(null);
  useEffect(() => {
    if (portal) api.portalMe().then((me) => setName(me.name)).catch(() => {});
  }, [portal]);
  if (!portal) return null;
  return (
    <div className="flex items-center gap-1">
      <span className="hidden max-w-40 truncate text-xs text-muted xl:inline" title={name ?? undefined}>
        {name}
      </span>
      <button
        onClick={() => fetch('/logout', { method: 'POST' }).finally(() => location.replace('/login'))}
        aria-label="Sign out"
        title="Sign out (everywhere)"
        className="grid size-9 place-items-center rounded-full text-muted hover:bg-surface-2 hover:text-ink"
      >
        <SignOut size={16} />
      </button>
    </div>
  );
}
