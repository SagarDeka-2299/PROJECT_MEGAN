// Stub: the call's analysis (owned by another agent; replaced at merge).
export default function CallInsightPanel({ callId }: { callId: string }) {
  return <div className="p-4 text-sm text-muted">The analysis of call {callId.slice(0, 8)} shows here.</div>;
}
