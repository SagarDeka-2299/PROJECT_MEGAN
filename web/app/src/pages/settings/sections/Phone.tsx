// Phone: calls in and out through Twilio — the account, who may call in, the
// URLs to paste into Twilio's console, readiness, and a dialer.

import { CheckCircle, Phone, PhoneOutgoing, WarningCircle } from '@phosphor-icons/react';
import { useEffect, useState } from 'react';
import { Badge, Button, Card, CardBody, CardHeader, Field, Input, Segmented, Select, Textarea } from '../../../components/ui';
import { api, type PhoneReadiness } from '../../../lib/api';
import { connection, useConnection, useTopic } from '../../../lib/connection';
import { navigate } from '../../../lib/router';
import { baseOf, useSuggestedBase } from '../base';
import { draft, useSettings } from '../draft';
import { Disclosure, Labelled, NumberSetting, SectionHead, SecretInput, Snippet, StringList } from '../parts';

/** An E.164 phone number: `+` and 7–15 digits, not starting with 0 (as vesperd checks). */
export const isE164 = (n: string) => /^\+[1-9]\d{6,14}$/.test(n);

/** Problems with the Twilio fields, by field (what vesperd's readiness check would say). */
export function phoneErrors(t: any, hasToken: boolean): Record<string, string> {
  const e: Record<string, string> = {};
  if (t.provider !== 'twilio') return e;
  if (!/^AC[0-9a-fA-F]{32}$/.test(t.twilio.account_sid)) e.account_sid = 'AC followed by 32 characters (Twilio console → Account info)';
  if (!hasToken && !t.twilio.auth_token?.trim()) e.auth_token = 'The auth token is missing';
  if (!isE164(t.twilio.from_number)) e.from_number = 'A Twilio number in E.164, like +14155550123';
  if (t.public_url && !/^https:\/\//.test(t.public_url)) e.public_url = 'Twilio calls back over https:// only';
  return e;
}

export default function PhoneSection() {
  const { base, cfg } = useSettings();
  const t = cfg.telephony;
  const suggested = useSuggestedBase();
  const topic = useTopic<PhoneReadiness>('phone');
  const [fetched, setFetched] = useState<PhoneReadiness | null>(null);
  useEffect(() => {
    if (!topic) api.phone().then(setFetched).catch(() => {});
  }, [topic]);
  const ready = topic ?? fetched;
  const e = phoneErrors(t, !!base.telephony.twilio.has_token);
  const on = t.provider === 'twilio';
  const pub = baseOf(t.public_url, suggested.url);
  const voiceUrl = ready?.voice_url ?? `${pub}/telephony/twilio/voice`;
  const statusUrl = ready?.status_url ?? `${pub}/telephony/twilio/status`;
  const flows: string[] = (base.flows || []).map((f: any) => f.name);
  return (
    <>
      <SectionHead title="Phone">Phone calls in and out through Twilio. VESPER answers your Twilio number, and can call people for you or for an agent.</SectionHead>
      <div className="grid gap-4">
        <Readiness ready={ready} />
        <Card>
          <CardHeader icon={<Phone size={16} />} title="Provider" />
          <CardBody className="grid gap-4">
            <Segmented
              label="Phone provider"
              value={on ? 'twilio' : ''}
              onChange={(v) => draft.setAt('telephony.provider', v)}
              options={[
                { value: '', label: 'Off' },
                { value: 'twilio', label: 'Twilio' },
              ]}
            />
            {on && (
              <>
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field label="Account SID" hint="Twilio console → Account info." error={t.twilio.account_sid ? e.account_sid : undefined}>
                    {(p) => <Input {...p} spellCheck={false} className="font-mono text-[13px]" placeholder="AC…" value={t.twilio.account_sid} onChange={(ev) => draft.setAt('telephony.twilio.account_sid', ev.target.value.trim())} />}
                  </Field>
                  <SecretInput label="Auth token" saved={!!base.telephony.twilio.has_token} value={t.twilio.auth_token || ''} onChange={(v) => draft.setAt('telephony.twilio.auth_token', v)} error={e.auth_token} />
                  <Field label="From number" hint="Your Twilio number, in E.164." error={t.twilio.from_number ? e.from_number : undefined}>
                    {(p) => <Input {...p} type="tel" spellCheck={false} placeholder="+14155550123" value={t.twilio.from_number} onChange={(ev) => draft.setAt('telephony.twilio.from_number', ev.target.value.replace(/[\s()-]/g, ''))} />}
                  </Field>
                  <Field label={<Labelled text="Public URL" path="telephony.public_url" />} hint={suggested.from === 'portal' ? `Behind the portal: ${suggested.url}` : 'The https:// address Twilio reaches this vesperd at.'} error={e.public_url}>
                    {(p) => <Input {...p} type="url" spellCheck={false} placeholder={suggested.url} value={t.public_url} onChange={(ev) => draft.setAt('telephony.public_url', ev.target.value.trim())} />}
                  </Field>
                </div>
                {!t.public_url && suggested.url.startsWith('https://') && (
                  <Button size="sm" variant="ghost" className="justify-self-start" onClick={() => draft.setAt('telephony.public_url', suggested.url)}>
                    Use {suggested.url}
                  </Button>
                )}
              </>
            )}
          </CardBody>
        </Card>
        {on && (
          <Card>
            <CardHeader icon={<Phone size={16} />} title="Set up Twilio" subtitle="Three steps in Twilio’s console." />
            <CardBody className="grid gap-4">
              <ol className="grid gap-4">
                <Step n={1} title="Buy or pick a number with Voice">Twilio console → Phone Numbers → Manage → Active numbers. Put it under From number above, with your Account SID and auth token, and save.</Step>
                <Step n={2} title="Point its calls at VESPER">
                  On the number’s page, under Voice configuration: “A call comes in” → Webhook, HTTP POST:
                  <Snippet text={voiceUrl} />
                  and “Call status changes”:
                  <Snippet text={statusUrl} />
                </Step>
                <Step n={3} title="Call it">Save the number in Twilio, then call it: VESPER answers. Or place a call below.</Step>
              </ol>
              {!ready?.voice_url && <p className="text-xs text-muted">These use {pub}; vesperd shows its own once phone calls are ready.</p>}
            </CardBody>
          </Card>
        )}
        {on && (
          <Card>
            <CardHeader icon={<Phone size={16} />} title="Incoming calls" />
            <CardBody className="grid gap-4">
              <Segmented
                label="Incoming calls"
                value={t.inbound}
                onChange={(v) => draft.setAt('telephony.inbound', v)}
                options={[
                  { value: 'answer', label: 'Answer' },
                  { value: 'reject', label: 'Reject' },
                ]}
              />
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label={<Labelled text="Call flow" path="telephony.inbound_flow" />} hint="What incoming calls follow.">
                  {(p) => (
                    <Select {...p} value={t.inbound_flow} onChange={(ev) => draft.setAt('telephony.inbound_flow', ev.target.value)}>
                      <option value="">Open conversation</option>
                      {flows.map((f) => (
                        <option key={f} value={f}>
                          {f}
                        </option>
                      ))}
                      {t.inbound_flow && !flows.includes(t.inbound_flow) && <option value={t.inbound_flow}>{`${t.inbound_flow} (not saved)`}</option>}
                    </Select>
                  )}
                </Field>
                <NumberSetting path="telephony.max_minutes" label="Longest call" hint="0: no limit beyond the account’s." unit="min" />
              </div>
              <Field label={<Labelled text="Greeting" path="telephony.greeting" />} hint="Said as soon as a call connects. Empty: VESPER waits for the caller.">
                {(p) => <Input {...p} value={t.greeting} placeholder="Hi, this is VESPER. How can I help?" onChange={(ev) => draft.setAt('telephony.greeting', ev.target.value)} />}
              </Field>
              <StringList label="Only these numbers may call in" hint="E.164. Empty: anyone." items={t.allow_from} onChange={(v) => draft.setAt('telephony.allow_from', v)} placeholder="+14155550123" max={16} validate={(v) => (!isE164(v) ? 'Not a number like +14155550123' : t.allow_from.includes(v) ? 'Already on the list' : null)} />
              <Disclosure title="Advanced">
                <Field label={<Labelled text="Twilio API" path="telephony.twilio.api_base" />} hint="Change only for a test double.">
                  {(p) => <Input {...p} type="url" spellCheck={false} value={t.twilio.api_base} onChange={(ev) => draft.setAt('telephony.twilio.api_base', ev.target.value)} />}
                </Field>
              </Disclosure>
            </CardBody>
          </Card>
        )}
        {on && <Dialer ready={!!ready?.ready} flows={flows} />}
      </div>
    </>
  );
}

function Step({ n, title, children }: { n: number; title: string; children: React.ReactNode }) {
  return (
    <li className="grid grid-cols-[28px_1fr] gap-3">
      <span className="grid size-7 place-items-center rounded-full bg-accent-soft text-[13px] font-semibold text-accent">{n}</span>
      <div className="grid min-w-0 gap-2 text-[13px] text-body">
        <b className="font-medium text-ink">{title}</b>
        {children}
      </div>
    </li>
  );
}

function Readiness({ ready }: { ready: PhoneReadiness | null }) {
  if (!ready) return null;
  return (
    <div role="status" className={`flex items-start gap-3 rounded-[var(--radius)] border p-3 text-[13px] ${ready.ready ? 'border-[color-mix(in_srgb,var(--success)_35%,var(--hairline))] bg-[color-mix(in_srgb,var(--success)_8%,var(--surface))]' : 'border-hairline bg-surface'}`}>
      {ready.ready ? <CheckCircle size={18} weight="fill" className="shrink-0 text-success" /> : <WarningCircle size={18} weight="fill" className="shrink-0 text-warn" />}
      <div className="min-w-0 flex-1">
        <b className="font-medium text-ink">{ready.ready ? `Ready: calls come from ${ready.from}` : 'Not ready for phone calls'}</b>
        {!ready.ready && ready.why_not && <p className="text-muted">{ready.why_not}</p>}
        {ready.ready && <p className="text-muted">{ready.inbound === 'answer' ? 'Incoming calls are answered.' : 'Incoming calls are rejected.'}</p>}
      </div>
      <Badge tone={ready.ready ? 'success' : 'neutral'}>{ready.provider || 'off'}</Badge>
    </div>
  );
}

function Dialer({ ready, flows }: { ready: boolean; flows: string[] }) {
  const control = useConnection((s) => s.control);
  const live = useConnection((s) => s.status === 'connected');
  const [to, setTo] = useState('');
  const [instructions, setInstructions] = useState('');
  const [greeting, setGreeting] = useState('');
  const [flow, setFlow] = useState('');
  const [busy, setBusy] = useState(false);
  const [state, setState] = useState<{ ok: boolean; text: string } | null>(null);
  const bad = to && !isE164(to) ? 'A number like +14155550123' : null;
  const dial = async () => {
    if (!isE164(to) || !instructions.trim()) return;
    setBusy(true);
    setState({ ok: true, text: `Calling ${to}…` });
    try {
      const r = await connection.rpc<{ to: string; provider_call_id: string }>('phone.dial', { to, instructions: instructions.trim(), greeting: greeting.trim(), flow });
      setState({ ok: true, text: `Ringing ${r.to} (Twilio call ${r.provider_call_id}). Follow it on the Live page; end it there.` });
    } catch (e) {
      setState({ ok: false, text: `The call could not be placed: ${(e as Error).message}` });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card>
      <CardHeader icon={<PhoneOutgoing size={16} />} title="Place a call" subtitle="VESPER holds the conversation by itself, following your instructions." />
      <CardBody>
        <form
          className="grid gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void dial();
          }}
        >
          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="Number" error={bad}>
              {(p) => <Input {...p} type="tel" placeholder="+14155550123" value={to} onChange={(e) => setTo(e.target.value.replace(/[\s()-]/g, ''))} />}
            </Field>
            <Field label="Call flow" hint="Optional.">
              {(p) => (
                <Select {...p} value={flow} onChange={(e) => setFlow(e.target.value)}>
                  <option value="">None: follow the instructions</option>
                  {flows.map((f) => (
                    <option key={f} value={f}>
                      {f}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          </div>
          <Field label="Instructions" hint="What the call is for: the goal, what to ask, what to confirm.">
            {(p) => <Textarea {...p} rows={3} value={instructions} onChange={(e) => setInstructions(e.target.value)} placeholder="Confirm Sam’s dentist appointment for Tuesday at 3 pm; if it doesn’t suit, ask which day does." />}
          </Field>
          <Field label="Greeting" hint="VESPER’s first words when they answer. Optional.">
            {(p) => <Input {...p} value={greeting} onChange={(e) => setGreeting(e.target.value)} placeholder="Hi, I’m calling on behalf of Sam." />}
          </Field>
          <div className="flex flex-wrap items-center gap-3">
            <Button type="submit" variant="primary" icon={<PhoneOutgoing size={14} />} loading={busy} disabled={!ready || !live || !control || !isE164(to) || !instructions.trim()}>
              Call
            </Button>
            {!ready && <span className="text-xs text-muted">Save a working Twilio setup first.</span>}
            {state && (
              <span role="status" className={`text-[13px] ${state.ok ? 'text-ink-2' : 'text-error'}`}>
                {state.text}{' '}
                {state.ok && !busy && (
                  <button type="button" className="text-accent underline" onClick={() => navigate('live')}>
                    Open Live
                  </button>
                )}
              </span>
            )}
          </div>
          <p className="text-xs text-muted">A call in progress is ended from the Live page. Phone calls cost money on your Twilio account.</p>
        </form>
      </CardBody>
    </Card>
  );
}
