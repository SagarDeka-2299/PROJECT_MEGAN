// One reflection in words: triage (how bad, about what, why), what went
// well and wrong, root causes, verdicts on earlier decisions and the
// decisions it made. Shared by the Insights feed and the call panel.

import { Badge, type Tone } from '../../components/ui';
import type { Decision } from '../../lib/api';
import { words } from '../../lib/format';
import { settingChange, VerdictBadge } from './decisions';

export const SEVERITY: Record<number, { label: string; tone: Tone }> = {
  0: { label: 'Fine', tone: 'success' },
  1: { label: 'Minor', tone: 'info' },
  2: { label: 'Notable', tone: 'warn' },
  3: { label: 'Bad', tone: 'error' },
};

export function SeverityBadge({ severity }: { severity: number }) {
  const s = SEVERITY[severity] ?? { label: `Severity ${severity}`, tone: 'neutral' as Tone };
  return (
    <Badge tone={s.tone} dot title={`Triage severity ${severity} of 3`}>
      {s.label} ({severity}/3)
    </Badge>
  );
}

const ACTION_WORD: Record<string, string> = { add_note: 'New note', revert: 'Revert', propose_setting: 'Setting proposal' };

function List({ title, items, tone }: { title: string; items?: string[]; tone: string }) {
  if (!items?.length) return null;
  return (
    <div className="min-w-0">
      <h4 className="mb-1 text-xs font-medium" style={{ color: tone }}>
        {title}
      </h4>
      <ul className="grid grid-cols-1 list-disc gap-0.5 pl-4 text-[13px] text-body marker:text-muted-soft">
        {items.map((x, i) => (
          <li key={i}>{x}</li>
        ))}
      </ul>
    </div>
  );
}

export function ReflectionBody({ r, decisions }: { r: any; decisions?: Map<string, Decision> }) {
  const triage = r?.triage ?? {};
  const body = r?.body;
  return (
    <div className="grid grid-cols-1 gap-3">
      <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted">
        <SeverityBadge severity={Number(triage.severity ?? 0)} />
        {(triage.categories ?? []).map((c: string) => (
          <Badge key={c}>{words(c)}</Badge>
        ))}
        {triage.reason && <span className="min-w-0">Triage: {triage.reason}</span>}
        {triage.source && <span>({triage.source === 'system1' ? 'by the fast model' : 'from the numbers'})</span>}
      </div>
      {r?.skipped ? (
        <p className="rounded-xl bg-surface-2 px-3 py-2 text-[13px] text-muted">Skipped: {r.skipped}</p>
      ) : body ? (
        <>
          {body.summary && <p className="text-sm text-ink">{body.summary}</p>}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <List title="Went well" items={body.went_well} tone="var(--success)" />
            <List title="Went wrong" items={body.went_wrong} tone="var(--error)" />
            <List title="Root causes" items={body.root_causes} tone="var(--warn)" />
          </div>
          {body.evaluations?.length > 0 && (
            <div>
              <h4 className="mb-1 text-xs font-medium text-muted">Verdicts on earlier decisions</h4>
              <ul className="grid grid-cols-1 gap-1">
                {body.evaluations.map((e: any, i: number) => (
                  <li key={i} className="flex flex-wrap items-baseline gap-1.5 text-[13px]">
                    <VerdictBadge verdict={e.verdict} />
                    <span className="text-ink-2">{decisions?.get(e.decision_id)?.title ?? e.decision_id}</span>
                    {e.evidence && <span className="text-xs text-muted">— {e.evidence}</span>}
                  </li>
                ))}
              </ul>
            </div>
          )}
          {body.decisions?.length > 0 && (
            <div>
              <h4 className="mb-1 text-xs font-medium text-muted">Decisions it made</h4>
              <ul className="grid grid-cols-1 gap-1">
                {body.decisions.map((d: any, i: number) => (
                  <li key={i} className="text-[13px]">
                    <Badge tone={d.action === 'revert' ? 'error' : d.action === 'propose_setting' ? 'warn' : 'accent'}>{ACTION_WORD[d.action] ?? words(d.action)}</Badge>{' '}
                    <span className="text-ink-2">{d.action === 'propose_setting' ? `${d.title ?? ''} (${settingChange({ path: d.path, to: d.to })})` : d.action === 'revert' ? (decisions?.get(d.id)?.title ?? d.id) : (d.note ?? d.title)}</span>
                    {d.rationale && <span className="block text-xs text-muted">Why: {d.rationale}</span>}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </>
      ) : (
        <p className="text-[13px] text-muted">No reflection text.</p>
      )}
    </div>
  );
}
