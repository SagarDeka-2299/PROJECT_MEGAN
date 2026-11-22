// About: read-only facts about the connection, and the way back to the classic app.

import { ArrowCounterClockwise, ArrowSquareOut, Info, PlugsConnected } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, Card, CardBody } from '../../../components/ui';
import { url } from '../../../lib/api';
import { useConnection } from '../../../lib/connection';
import { draft, useSettings } from '../draft';
import { CardHeader, SectionHead } from '../parts';

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="grid gap-1 border-b border-hairline py-2.5 last:border-0 sm:grid-cols-[200px_1fr] sm:gap-4">
      <dt className="text-[13px] text-muted">{label}</dt>
      <dd className="min-w-0 break-words text-[13px] text-ink-2">{children}</dd>
    </div>
  );
}

export default function AboutSection() {
  const { base } = useSettings();
  const webrtc = useConnection((s) => s.webrtc);
  const address = useConnection((s) => s.address);
  const portal = useConnection((s) => s.portal);
  const control = useConnection((s) => s.control);
  const status = useConnection((s) => s.status);
  const [sure, setSure] = useState(false);
  return (
    <>
      <SectionHead title="About">How this app reaches VESPER. These are set in vesperd’s config file, not here.</SectionHead>
      <div className="grid gap-4">
        <Card>
          <CardHeader icon={<PlugsConnected size={16} />} title="Connection" />
          <CardBody>
            <dl>
              <Row label="vesperd">
                <code className="font-mono">{portal ? `${location.host} (through the portal)` : address}</code> <Badge tone={status === 'connected' ? 'success' : 'warn'}>{status}</Badge>
              </Row>
              <Row label="Changes">{control ? 'Allowed ([remote] control is on)' : 'Observe only: [remote] control is off in vesperd’s config'}</Row>
              <Row label="Browser calls over WebRTC">
                {webrtc ? <Badge tone="success">Available</Badge> : <Badge>Not available</Badge>} <span className="text-muted">{webrtc ? 'Opus over UDP; the WebSocket stays as the fallback.' : 'Calls stream PCM over the WebSocket. Turn on [webrtc] in vesperd’s config (and open its UDP ports) for lower latency.'}</span>
              </Row>
              <Row label="Defaults">{`Version ${base.defaults_version}`}</Row>
            </dl>
          </CardBody>
        </Card>
        <Card>
          <CardHeader icon={<Info size={16} />} title="More" />
          <CardBody className="grid gap-3">
            <div className="flex flex-wrap items-center gap-3">
              <Button
                variant={sure ? 'danger' : 'secondary'}
                icon={<ArrowCounterClockwise size={14} />}
                onBlur={() => setSure(false)}
                onClick={() => {
                  if (!sure) return setSure(true);
                  setSure(false);
                  draft.resetAll();
                }}
              >
                {sure ? 'Reset them all' : 'Reset settings to the defaults'}
              </Button>
              <span className="text-xs text-muted">Models, voices, prompts, the pipeline and learning go back to the defaults in the code (not your tools, flows, agents or phone). Save to keep it, or discard.</span>
            </div>
            <a href={url('/classic')} className="inline-flex items-center gap-1.5 text-[13px] font-medium text-accent hover:underline">
              Open the classic app <ArrowSquareOut size={14} />
            </a>
          </CardBody>
        </Card>
      </div>
    </>
  );
}
