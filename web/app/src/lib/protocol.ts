// The remote protocol vesperd speaks over its WebSocket (see crates/vesper-observe).
// Server → client frames are JSON tagged by `kind`; the call's audio travels as
// binary frames (i16 LE mono PCM) or, with WebRTC, over a peer connection.

/** The coarse phase of a call (vesper::Phase). */
export type Phase = 'idle' | 'listening' | 'hearing_user' | 'thinking' | 'speaking' | 'interrupted' | string;

/** One session event, as `{type, data}` (vesper::SessionEvent, snake_case). */
export interface SessionEvent {
  type: string;
  data?: any;
}

/** An event with its sequence number and time into the call. */
export interface Stamped {
  seq: number;
  t_ms: number;
  event: SessionEvent;
}

/** Per-turn latency (ms). */
export interface Latency {
  asr?: number | null;
  turn_detect?: number | null;
  llm_first_token?: number | null;
  first_audio?: number | null;
  response?: number | null;
}

/** The call as it is now (vesper::Snapshot): loosely typed, it grows over time. */
export interface Snapshot {
  phase?: Phase;
  counters?: { turns?: number; barge_ins?: number; fillers?: number; judge_failures?: number; warnings?: number; errors?: number };
  latency?: Latency;
  [key: string]: any;
}

export interface Rates {
  input_rate: number;
  output_rate: number;
}

/** A live call as this client sees it (`calls` frame). */
export interface LiveCall {
  id: string;
  /** Its agent's name. */
  agent: string;
  /** Started by this client. */
  own: boolean;
  /** Followed by this client (not its own). */
  watching: boolean;
}

export type ServerFrame =
  | { kind: 'hello'; control: boolean; webrtc?: boolean }
  | { kind: 'idle' }
  | { kind: 'calls'; calls: LiveCall[] }
  | { kind: 'call_started'; audio: Rates | null; id?: string; agent?: string }
  | { kind: 'webrtc_answer'; sdp: string }
  | { kind: 'snapshot'; snapshot: Snapshot }
  | ({ kind: 'event' } & Stamped)
  | { kind: 'call_ended' }
  | { kind: 'usage'; usage: any }
  | { kind: 'voice'; voice: any }
  | { kind: 'settings'; settings: any }
  | { kind: 'checked'; check: any }
  | { kind: 'agent'; agent: any }
  | { kind: 'topic'; topic: string; data: any }
  | { kind: 'reply'; id: any; op: string; ok: boolean; data?: any; error?: string }
  | { kind: 'ack'; op: string }
  | { kind: 'error'; message: string };

/** Commands the session's director runs during a call (answered by ack/error). */
export type DirectorCommand =
  | { op: 'interrupt' }
  | { op: 'insert_event'; text: string }
  | { op: 'insert_speech'; text: string }
  | { op: 'insert_sound'; pcm_base64: string; sample_rate: number }
  | { op: 'cache_answer'; question: string; answer: string }
  | { op: 'clear_cache' }
  | { op: 'camera_frame'; jpeg_base64: string };

/** Commands the host runs (answered by ack/error, or a later frame). */
export type HostCommand =
  | { op: 'start_call'; agent?: string | null; flow?: string | null; webrtc?: { sdp: string } }
  | { op: 'end_call' }
  | { op: 'watch'; call: string | null }
  | { op: 'enroll'; pcm: string }
  | { op: 'forget_voice' }
  | { op: 'add_filler'; text: string }
  | { op: 'remove_filler'; id: number }
  | { op: 'save_settings'; settings: any }
  | { op: 'check_model'; id: string; provider: string; model: any; settings: any; preview?: boolean; text?: string }
  | { op: 'agent_message'; id: string; messages: { role: string; content: string }[] }
  | { op: 'tool_op'; id: string; action: string; args: any }
  | { op: 'provider_op'; id: string; action: string; args: any };

/**
 * Host ops answered by a `reply` frame (see Connection.rpc):
 * insight.reanalyze {call_id} · insight.reflect {call_id} · insight.consolidate ·
 * insight.decide {id, action: accept|reject|revert|restore, why} ·
 * insight.note.add {note, category, priority, why} · insight.note.edit {id, note, priority} ·
 * jobs.retry {id} · jobs.cancel {id} ·
 * agents.token.create {name, scopes[]} → {token, secret} · agents.token.revoke {id} ·
 * phone.dial {to, instructions, greeting, flow} → {token, provider_call_id, to} · phone.hangup {token?}
 */
export type RpcOp =
  | 'insight.reanalyze'
  | 'insight.reflect'
  | 'insight.consolidate'
  | 'insight.decide'
  | 'insight.note.add'
  | 'insight.note.edit'
  | 'jobs.retry'
  | 'jobs.cancel'
  | 'agents.token.create'
  | 'agents.token.revoke'
  | 'phone.dial'
  | 'phone.hangup';

/** Topics vesperd keeps current (frame kind `topic`). */
export type TopicName = 'jobs' | 'job' | 'insight' | 'agents' | 'phone' | string;
