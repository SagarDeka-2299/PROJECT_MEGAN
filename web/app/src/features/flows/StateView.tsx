// Stub: the call flow graph and where the call has been (owned by another
// agent; replaced at merge).
export default function StateView({ events, flow }: { events: { t: number; type: string; data: any }[]; flow: any | null }) {
  const moves = events.filter((e) => e.type === 'state_changed');
  return (
    <div className="grid gap-1 p-4 text-sm text-muted">
      <p>{flow?.name ? `Flow: ${flow.name}` : 'No call flow'}</p>
      {moves.map((e, i) => (
        <p key={i} className="font-mono text-xs">
          {(e.t / 1000).toFixed(1)} s · {e.data?.from} → {e.data?.to}
        </p>
      ))}
    </div>
  );
}
