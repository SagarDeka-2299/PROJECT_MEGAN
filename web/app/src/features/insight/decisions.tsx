// Decisions (playbook notes, setting proposals, observations) in words and
// badges, and the dialog that accepts, rejects, reverts or restores one.

import { Eye, NotePencil, SlidersHorizontal } from '@phosphor-icons/react';
import { useState, type ReactNode } from 'react';
import { Badge, Button, Dialog, Field, Textarea, type Tone } from '../../components/ui';
import type { Decision } from '../../lib/api';
import { words } from '../../lib/format';

export const STATUSES = ['active', 'proposed', 'superseded', 'reverted', 'rejected'] as const;
export const KINDS = ['note', 'setting', 'observation'] as const;
export const CATEGORIES = ['tone', 'brevity', 'accuracy', 'turn_taking', 'latency', 'knowledge', 'flow', 'empathy', 'clarity', 'other'] as const;
export const RELATIONS = ['refines', 'supersedes', 'reverts', 'extends'] as const;

export const STATUS_META: Record<string, { tone: Tone; label: string; color: string; hint: string }> = {
  active: { tone: 'success', label: 'Active', color: 'var(--success)', hint: 'VESPER follows it in every call' },
  proposed: { tone: 'warn', label: 'Proposed', color: 'var(--warn)', hint: 'waiting for a person to accept or reject it' },
  superseded: { tone: 'info', label: 'Superseded', color: 'var(--info)', hint: 'replaced by a newer decision' },
  reverted: { tone: 'error', label: 'Reverted', color: 'var(--error)', hint: 'stopped (it hurt, or someone reverted it)' },
  rejected: { tone: 'neutral', label: 'Rejected', color: 'var(--muted)', hint: 'a person turned the proposal down' },
};

export function statusMeta(status: string) {
  return STATUS_META[status] ?? { tone: 'neutral' as Tone, label: words(status), color: 'var(--muted)', hint: '' };
}

export function KindIcon({ kind, size = 14 }: { kind: string; size?: number }) {
  if (kind === 'setting') return <SlidersHorizontal size={size} weight="bold" aria-hidden />;
  if (kind === 'observation') return <Eye size={size} weight="bold" aria-hidden />;
  return <NotePencil size={size} weight="bold" aria-hidden />;
}

export const KIND_LABEL: Record<string, string> = { note: 'Note', setting: 'Setting', observation: 'Observation' };

export function StatusBadge({ status }: { status: string }) {
  const m = statusMeta(status);
  return (
    <Badge tone={m.tone} dot title={m.hint}>
      {m.label}
    </Badge>
  );
}

const num = (v: unknown) => (typeof v === 'number' ? (Number.isInteger(v) ? String(v) : v.toFixed(2).replace(/\.?0+$/, '')) : v === undefined || v === null ? '?' : String(v));

/** A setting change in words: "filler_after_ms 1200 → 900". */
export function settingChange(change: any): string {
  const path = String(change?.path ?? '?');
  const name = path.split('.').pop() ?? path;
  const from = change?.from;
  return from === undefined || from === null ? `${name} → ${num(change?.to)}` : `${name} ${num(from)} → ${num(change?.to)}`;
}

/** What a decision says: a note's text, a setting change, or its title. */
export function decisionText(d: Pick<Decision, 'kind' | 'change' | 'title'>): string {
  if (d.kind === 'note' && typeof d.change?.note === 'string' && d.change.note.trim()) return d.change.note;
  if (d.kind === 'setting') return settingChange(d.change);
  return d.title;
}

export const PRIORITY_LABEL: Record<number, string> = { 1: 'High', 2: 'Normal', 3: 'Low' };

/** Verdict counts per decision from a graph's evaluations. */
export function verdictCounts(evaluations: { decision_id: string; verdict: string }[]): Map<string, { helped: number; hurt: number; neutral: number; unclear: number }> {
  const out = new Map<string, { helped: number; hurt: number; neutral: number; unclear: number }>();
  for (const e of evaluations) {
    const c = out.get(e.decision_id) ?? { helped: 0, hurt: 0, neutral: 0, unclear: 0 };
    if (e.verdict === 'helped' || e.verdict === 'hurt' || e.verdict === 'neutral' || e.verdict === 'unclear') c[e.verdict] += 1;
    out.set(e.decision_id, c);
  }
  return out;
}

export const VERDICT_META: Record<string, { tone: Tone; label: string; color: string }> = {
  helped: { tone: 'success', label: 'Helped', color: 'var(--success)' },
  hurt: { tone: 'error', label: 'Hurt', color: 'var(--error)' },
  neutral: { tone: 'neutral', label: 'Neutral', color: 'var(--muted)' },
  unclear: { tone: 'neutral', label: 'Unclear', color: 'var(--muted-soft)' },
};

export function VerdictBadge({ verdict }: { verdict: string }) {
  const m = VERDICT_META[verdict] ?? { tone: 'neutral' as Tone, label: words(verdict) };
  return <Badge tone={m.tone}>{m.label}</Badge>;
}

export type DecideAction = 'accept' | 'reject' | 'revert' | 'restore';

/** The actions a decision in `status` allows. */
export function actionsFor(status: string): DecideAction[] {
  if (status === 'proposed') return ['accept', 'reject'];
  if (status === 'active') return ['revert'];
  if (status === 'reverted' || status === 'superseded' || status === 'rejected') return ['restore'];
  return [];
}

export const ACTION_LABEL: Record<DecideAction, string> = { accept: 'Accept', reject: 'Reject', revert: 'Revert', restore: 'Restore' };

/** Ask for an optional reason, then decide. */
export function DecideDialog({ decision, action, onClose, onDecide, busy }: { decision: Decision | null; action: DecideAction | null; onClose: () => void; onDecide: (why: string) => void; busy?: boolean }) {
  const [why, setWhy] = useState('');
  const open = !!decision && !!action;
  const close = () => {
    setWhy('');
    onClose();
  };
  const verbs: Record<DecideAction, ReactNode> = {
    accept: 'VESPER starts following it from the next call.',
    reject: 'It stays in the history as rejected.',
    revert: 'VESPER stops following it; it stays in the history as reverted.',
    restore: 'It becomes active again.',
  };
  return (
    <Dialog
      open={open}
      onClose={close}
      title={action && decision ? `${ACTION_LABEL[action]}: ${decision.title}` : ''}
      footer={
        <>
          <Button variant="ghost" onClick={close}>
            Cancel
          </Button>
          <Button
            variant={action === 'reject' || action === 'revert' ? 'danger' : 'primary'}
            loading={busy}
            onClick={() => {
              onDecide(why.trim());
              setWhy('');
            }}
          >
            {action ? ACTION_LABEL[action] : ''}
          </Button>
        </>
      }
    >
      {decision && action && (
        <div className="grid grid-cols-1 gap-3">
          <p className="rounded-xl bg-surface-2 px-3 py-2 text-sm text-ink-2">{decisionText(decision)}</p>
          <p className="text-sm text-muted">{verbs[action]}</p>
          <Field label="Reason (optional)" hint="Kept in the decision's history, so later reflections know why.">
            {(p) => <Textarea {...p} value={why} onChange={(e) => setWhy(e.target.value)} maxLength={400} />}
          </Field>
        </div>
      )}
    </Dialog>
  );
}
