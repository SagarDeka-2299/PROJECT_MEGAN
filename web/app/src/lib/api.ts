// Reads over plain HTTP (GET /api/…) from vesperd. Writes go over the
// WebSocket (connection.send / connection.rpc), so `[remote] control` and the
// portal's session apply to them.

import { connection } from './connection';

async function get<T>(path: string): Promise<T> {
  const res = await fetch(connection.http + path, { cache: 'no-store' });
  if (res.status === 401 && connection.state.portal) {
    location.replace('/login');
    throw new Error('signed out');
  }
  if (!res.ok) throw new Error(`${path}: HTTP ${res.status}`);
  return res.json() as Promise<T>;
}

/** A URL on vesperd (for <audio src>, downloads). */
export const url = (path: string) => connection.http + path;

const q = (params: Record<string, string | number | undefined | null>) => {
  const s = Object.entries(params)
    .filter(([, v]) => v !== undefined && v !== null && v !== '')
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
    .join('&');
  return s ? `?${s}` : '';
};

// ── Calls ────────────────────────────────────────────────────────────────

export interface CallListItem {
  id: string;
  started_at: string;
  ended_at: string | null;
  secs: number;
  preview: string | null;
  turns: number;
  channel?: string;
  direction?: string;
  peer?: string | null;
  requested_by?: string | null;
  quality?: number | null;
  sentiment?: number | null;
  emotion?: string | null;
  outcome?: string | null;
  summary?: string | null;
}

export interface CallsResponse {
  calls: CallListItem[];
  /** All-time latency per task (provider calls). */
  latency: Record<string, any> | null;
  /** All-time usage per task. */
  usage: Record<string, any> | null;
}

export const api = {
  /** Past calls, newest first, with all-time latency and usage per task. */
  calls: () => get<CallsResponse>('/api/calls'),
  /** One call: its record (transcript), latency, usage, events in plain words, recording URL. */
  call: (id: string, all = false) => get<any>(`/api/calls/${id}${all ? '?all=1' : ''}`),
  /** A call's events for the pipeline timeline: `{events: [{t, type, data}]}`. */
  timeline: (id: string) => get<{ events: { t: number; type: string; data: any }[] }>(`/api/calls/${id}/timeline`),
  /** A call's whole state right after event `seq`. */
  stateAt: (id: string, seq: number) => get<any>(`/api/calls/${id}/state?seq=${seq}`),
  /** The live call's latency and usage. */
  live: () => get<any>('/api/calls/live'),
  /** The live call's events after `after`, in plain words. */
  liveEvents: (after = 0) => get<{ id: string; events: any[]; last: number }>(`/api/calls/live/events?after=${after}`),

  // ── Insight (analytics, reflection, decisions) ─────────────────────────
  /** The analytics page in one answer (see vesper_insight::trends::Dashboard). */
  dashboard: (p: { bucket?: 'hour' | 'day' | 'week' | 'month'; from?: number; to?: number; tz?: number }) => get<Dashboard>(`/api/insight/dashboard${q(p)}`),
  /** Everything insight knows about one call (null: not analysed yet → 404). */
  insightCall: (id: string) => get<any>(`/api/insight/calls/${id}`),
  decisions: (p: { status?: string; kind?: string; call?: string; limit?: number } = {}) => get<{ decisions: Decision[] }>(`/api/insight/decisions${q(p)}`),
  graph: (limit = 300) => get<DecisionGraph>(`/api/insight/graph?limit=${limit}`),
  playbook: () => get<{ notes: Decision[]; prompt: string | null }>('/api/insight/playbook'),
  reflections: (limit = 50) => get<{ reflections: any[] }>(`/api/insight/reflections?limit=${limit}`),
  insightSummary: () => get<{ analysed: number; playbook: number; proposals: number; jobs: any }>('/api/insight/summary'),

  // ── Background jobs, agents, phone ─────────────────────────────────────
  jobs: (p: { status?: string; kind?: string; limit?: number; before?: number } = {}) => get<{ jobs: Job[]; stats: any }>(`/api/jobs${q(p)}`),
  agentTokens: () => get<{ tokens: any[] }>('/api/agents/tokens'),
  phone: () => get<PhoneReadiness>('/api/phone'),

  /** Behind the portal: who is signed in and the public base URL for agents and Twilio. */
  portalMe: () => get<{ name: string; route?: string; base_url?: string }>('/portal/me'),
};

// ── Shapes ───────────────────────────────────────────────────────────────

export interface TrendPoint {
  start_ms: number;
  label: string;
  calls: number;
  minutes: number;
  avg_duration_s: number | null;
  quality: number | null;
  judged_quality: number | null;
  sentiment: number | null;
  sentiment_end: number | null;
  response_p50_ms: number | null;
  response_p95_ms: number | null;
  interruptions_per_call: number | null;
  user_turns_per_call: number | null;
  errors: number;
  failovers: number;
  cost_usd: number;
  tokens: number;
  resolved_rate: number | null;
  goal_rate: number | null;
  csat: number | null;
}

export interface Overview {
  calls: number;
  minutes: number;
  avg_duration_s: number | null;
  quality: number | null;
  judged_quality: number | null;
  sentiment: number | null;
  response_p50_ms: number | null;
  resolved_rate: number | null;
  goal_rate: number | null;
  interruptions_per_call: number | null;
  errors: number;
  cost_usd: number;
  csat: number | null;
  negative_share: number | null;
}

export interface Dashboard {
  overview: Overview;
  previous: Overview;
  series: TrendPoint[];
  /** calls[weekday 0=Mon][hour 0..23]. */
  heatmap: { calls: number[][]; minutes: number[][]; max_calls: number };
  emotions: Record<string, number>;
  emotion_series: { start_ms: number; label: string; counts: Record<string, number>; negative_share: number | null }[];
  sentiment_histogram: number[];
  quality_histogram: number[];
  latency_histogram: number[];
  channels: Record<string, number>;
  outcomes: Record<string, number>;
  topics: [string, number][];
  issues: [string, number, string][];
  mood_arc: (number | null)[];
  recent: any[];
}

export interface Decision {
  id: string;
  title: string;
  kind: 'note' | 'setting' | 'observation' | string;
  change: any;
  rationale: string;
  category: string;
  priority: number;
  status: 'proposed' | 'active' | 'superseded' | 'reverted' | 'rejected' | string;
  source: string;
  call_id: string | null;
  created_at_ms: number;
  updated_at_ms: number;
  status_note: string | null;
  score: number;
  evaluations: number;
}

export interface DecisionGraph {
  decisions: Decision[];
  edges: { from: string; to: string; relation: string; created_at_ms: number }[];
  calls: { call_id: string; started_at_ms: number; summary: string | null; quality: number; sentiment: number | null }[];
  evaluations: { decision_id: string; call_id: string; verdict: string; evidence: string; created_at_ms: number }[];
}

export interface Job {
  id: number;
  kind: string;
  key: string;
  payload: any;
  status: 'queued' | 'running' | 'done' | 'dead' | 'cancelled';
  priority: number;
  attempts: number;
  max_attempts: number;
  run_after_ms: number;
  lease_until_ms: number | null;
  last_error: string | null;
  result: any;
  created_at_ms: number;
  updated_at_ms: number;
  finished_at_ms: number | null;
}

export interface PhoneReadiness {
  provider: string;
  ready: boolean;
  why_not: string | null;
  inbound: string;
  from: string;
  voice_url: string | null;
  status_url: string | null;
}
