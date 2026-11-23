// Agent access: other agents using VESPER over MCP and A2A — the endpoints, tokens
// (shown once), and how to connect each kind of client.

import { Key, Plus, Robot, Trash, Warning } from '@phosphor-icons/react';
import { useEffect, useState } from 'react';
import { Badge, Button, Card, CardBody, Dialog, Field, Input, Switch, Tabs, Textarea } from '../../../components/ui';
import { api } from '../../../lib/api';
import { connection, useConnection, useTopic } from '../../../lib/connection';
import { ago } from '../../../lib/format';
import { baseOf, useSuggestedBase } from '../base';
import { draft, useSettings } from '../draft';
import { CardHeader, Labelled, SectionHead, Snippet } from '../parts';

export const SCOPES: { id: string; title: string; about: string }[] = [
  { id: 'read', title: 'Read', about: 'Status, call history, transcripts, analytics and the playbook.' },
  { id: 'calls', title: 'Calls', about: 'Steer the live call: say, tell, interrupt, end, teach an answer.' },
  { id: 'phone', title: 'Phone', about: 'Place phone calls (they cost money).' },
  { id: 'learn', title: 'Learn', about: 'Add notes, accept or revert decisions, ask for reflections.' },
];

const TOKEN = '<token>';

/** The connection guides, filled with the base URL and a token (or a placeholder). */
export function guides(base: string, token = TOKEN) {
  const mcp = `${base}/mcp`;
  const header = `Authorization: Bearer ${token}`;
  return {
    claude: `claude mcp add --transport http vesper ${mcp} --header "${header}"`,
    json: JSON.stringify({ mcpServers: { vesper: { type: 'http', url: mcp, headers: { Authorization: `Bearer ${token}` } } } }, null, 2),
    stdio: JSON.stringify({ mcpServers: { vesper: { command: 'npx', args: ['-y', 'mcp-remote', mcp, '--header', header] } } }, null, 2),
    codex: `[mcp_servers.vesper]\ncommand = "npx"\nargs = ["-y", "mcp-remote", "${mcp}", "--header", "${header}"]`,
    card: `${base}/.well-known/agent-card.json`,
    a2a: `${base}/a2a`,
    mcp,
  };
}

export default function InteropSection() {
  const { cfg } = useSettings();
  const a = cfg.interop;
  const suggested = useSuggestedBase();
  const base = baseOf(a.public_url, suggested.url);
  const urlError = a.public_url && !/^https?:\/\//.test(a.public_url) ? 'Must start with https:// (or http://)' : null;
  const [tab, setTab] = useState<'claude' | 'json' | 'stdio' | 'codex' | 'others' | 'a2a'>('claude');
  const [secret, setSecret] = useState<string | null>(null);
  const g = guides(base, secret ?? TOKEN);
  return (
    <>
      <SectionHead title="Agent access">Let other agents — Claude Code, Codex, any MCP client or A2A agent — read VESPER’s calls, steer a live call or place phone calls, with a token you make here.</SectionHead>
      <div className="grid gap-4">
        <Card>
          <CardHeader icon={<Robot size={16} />} title="VESPER as an agent" subtitle="What other agents see." />
          <CardBody className="grid gap-4">
            <Switch checked={!!a.enabled} onChange={(v) => draft.setAt('interop.enabled', v)} label="Let other agents use VESPER" hint="Off: /mcp and /a2a answer no one." />
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label={<Labelled text="Name" path="interop.name" />} hint="In the agent card.">
                {(p) => <Input {...p} value={a.name} onChange={(e) => draft.setAt('interop.name', e.target.value)} />}
              </Field>
              <Field label={<Labelled text="Public URL" path="interop.public_url" />} hint={`Where agents reach this vesperd. Empty: taken from each request${suggested.from === 'portal' ? '; behind the portal it is your own URL' : ''}.`} error={urlError}>
                {(p) => <Input {...p} type="url" spellCheck={false} placeholder={suggested.url} value={a.public_url} onChange={(e) => draft.setAt('interop.public_url', e.target.value)} />}
              </Field>
            </div>
            {!a.public_url && suggested.from === 'portal' && (
              <Button size="sm" variant="ghost" className="justify-self-start" onClick={() => draft.setAt('interop.public_url', suggested.url)}>
                Use {suggested.url}
              </Button>
            )}
            <Field label={<Labelled text="Description" path="interop.description" />} hint="What other agents are told VESPER does.">
              {(p) => <Textarea {...p} rows={2} value={a.description} onChange={(e) => draft.setAt('interop.description', e.target.value)} />}
            </Field>
            <div className="grid gap-3 sm:grid-cols-3">
              <Snippet label="MCP endpoint" text={g.mcp} />
              <Snippet label="A2A endpoint" text={g.a2a} />
              <Snippet label="Agent card" text={g.card} />
            </div>
          </CardBody>
        </Card>
        <Tokens onSecret={setSecret} />
        <Card>
          <CardHeader icon={<Key size={16} />} title="Connect an agent" subtitle={secret ? 'Filled with the token you just made.' : `Replace ${TOKEN} with a token from above.`} />
          <CardBody className="grid gap-3">
            <Tabs
              label="Clients"
              value={tab}
              onChange={setTab}
              items={[
                { id: 'claude', label: 'Claude Code' },
                { id: 'json', label: 'Remote MCP (JSON)' },
                { id: 'stdio', label: 'Local-only clients' },
                { id: 'codex', label: 'Codex' },
                { id: 'others', label: 'Other clients' },
                { id: 'a2a', label: 'A2A agents' },
              ]}
            />
            {tab === 'claude' && <Snippet label="Run in a terminal" text={g.claude} hint="Adds VESPER as an MCP server over HTTP; then ask Claude about your calls." />}
            {tab === 'json' && <Snippet label="Any client with remote MCP" text={g.json} hint="Paste into the client’s MCP settings (an mcpServers object)." />}
            {tab === 'stdio' && <Snippet label="Clients that only run local (stdio) MCP servers" text={g.stdio} hint="The mcp-remote bridge (run with npx; needs Node.js) connects them to VESPER’s HTTP endpoint." />}
            {tab === 'codex' && <Snippet label="~/.codex/config.toml" text={g.codex} hint="Codex runs MCP servers locally, so it goes through the mcp-remote bridge." />}
            {tab === 'others' && (
              <div className="grid gap-2 text-[13px] text-body">
                <p>
                  <b className="font-medium text-ink">Antigravity, Grok, OpenClaw, Hermes</b> and other MCP clients: if the client can add a <b className="font-medium text-ink">remote (HTTP) MCP server</b>, paste the <button type="button" className="text-accent underline" onClick={() => setTab('json')}>Remote MCP (JSON)</button> form; if it only runs local commands, paste the <button type="button" className="text-accent underline" onClick={() => setTab('stdio')}>local-only (mcp-remote)</button> form.
                </p>
                <p className="text-muted">Check that client’s docs for where its MCP settings live.</p>
              </div>
            )}
            {tab === 'a2a' && (
              <div className="grid gap-3">
                <p className="text-[13px] text-body">Google ADK, LangGraph, CrewAI or any A2A client: point it at the agent card, and send the token as a bearer token.</p>
                <Snippet label="Agent card URL" text={g.card} />
                <Snippet label="Header" text={`Authorization: Bearer ${secret ?? TOKEN}`} />
              </div>
            )}
          </CardBody>
        </Card>
      </div>
    </>
  );
}

function Tokens({ onSecret }: { onSecret: (s: string | null) => void }) {
  const topic = useTopic<any>('agents');
  const live = useConnection((s) => s.status === 'connected');
  const control = useConnection((s) => s.control);
  const [fetched, setFetched] = useState<any[] | null>(null);
  const [making, setMaking] = useState(false);
  const [revoking, setRevoking] = useState<string | null>(null);
  useEffect(() => {
    if (topic?.tokens) return;
    api
      .agentTokens()
      .then((r) => setFetched(r.tokens))
      .catch(() => setFetched([]));
  }, [topic?.tokens]);
  const tokens: any[] = topic?.tokens ?? fetched ?? [];
  const revoke = async (id: string) => {
    if (revoking !== id) return setRevoking(id);
    setRevoking(null);
    try {
      await connection.rpc('interop.token.revoke', { id });
      setFetched((f) => f?.filter((t) => t.id !== id) ?? f);
      connection.notify('Token revoked', 'success');
    } catch (e) {
      connection.notify(`Could not revoke it: ${(e as Error).message}`, 'error');
    }
  };
  return (
    <Card>
      <CardHeader
        icon={<Key size={16} />}
        title="Tokens"
        subtitle="Each agent gets its own; only what its scopes allow. Revoke one to cut it off."
        actions={
          <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => setMaking(true)} disabled={!live || !control}>
            New token
          </Button>
        }
      />
      <CardBody className="grid gap-2">
        {tokens.map((t) => (
          <div key={t.id} className="flex flex-wrap items-center gap-2 rounded-xl border border-hairline px-3 py-2">
            <div className="min-w-0 flex-1">
              <b className="block truncate text-[13px] font-medium text-ink">{t.name}</b>
              <span className="text-xs text-muted">
                <code className="font-mono">{t.hint}…</code> · made {ago(t.created_at * 1000)} · {t.last_used_at ? `last used ${ago(t.last_used_at * 1000)}` : 'never used'}
              </span>
            </div>
            <div className="flex flex-wrap gap-1">
              {(t.scopes || []).map((s: string) => (
                <Badge key={s} tone={s === 'phone' ? 'warn' : 'neutral'}>
                  {s}
                </Badge>
              ))}
            </div>
            <Button size="sm" variant={revoking === t.id ? 'danger' : 'ghost'} icon={<Trash size={14} />} onClick={() => revoke(t.id)} onBlur={() => setRevoking((r) => (r === t.id ? null : r))} disabled={!live || !control}>
              {revoking === t.id ? 'Revoke for good' : 'Revoke'}
            </Button>
          </div>
        ))}
        {!tokens.length && <p className="text-[13px] text-muted">No tokens yet. A client on this machine needs none; anything else does.</p>}
      </CardBody>
      {making && (
        <NewToken
          onClose={() => setMaking(false)}
          onMade={(t, secret) => {
            setFetched((f) => (f ? [...f, t] : f));
            onSecret(secret);
          }}
        />
      )}
    </Card>
  );
}

function NewToken({ onClose, onMade }: { onClose: () => void; onMade: (t: any, secret: string) => void }) {
  const [name, setName] = useState('');
  const [scopes, setScopes] = useState<string[]>(['read']);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [secret, setSecret] = useState<string | null>(null);
  const make = async () => {
    if (!name.trim()) return setError('Give it a name: the agent that will use it');
    if (!scopes.length) return setError('Pick at least one scope');
    setBusy(true);
    setError(null);
    try {
      const r = await connection.rpc<{ token: any; secret: string }>('interop.token.create', { name: name.trim(), scopes });
      setSecret(r.secret);
      onMade(r.token, r.secret);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={secret ? 'Your new token' : 'New token'}
      footer={
        secret ? (
          <Button variant="ink" onClick={onClose}>
            I’ve copied it
          </Button>
        ) : (
          <>
            <Button variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button variant="primary" onClick={make} loading={busy}>
              Make token
            </Button>
          </>
        )
      }
    >
      {secret ? (
        <div className="grid gap-3">
          <p className="flex items-start gap-2 rounded-xl bg-[color-mix(in_srgb,var(--warn)_12%,var(--surface))] p-3 text-[13px] text-ink-2">
            <Warning size={16} className="mt-0.5 shrink-0 text-warn" />
            Copy it now: it is shown only this once. vesperd keeps only a hash of it.
          </p>
          <Snippet label={name} text={secret} />
          <p className="text-xs text-muted">The connection guides on this page are filled with it until you leave.</p>
        </div>
      ) : (
        <form
          className="grid gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void make();
          }}
        >
          <Field label="Name" hint="Which agent uses it, e.g. Claude Code on my laptop.">
            {(p) => <Input {...p} autoFocus maxLength={60} value={name} onChange={(e) => setName(e.target.value)} />}
          </Field>
          <fieldset className="grid gap-2">
            <legend className="mb-1 text-[13px] font-medium text-ink-2">What it may do</legend>
            {SCOPES.map((s) => (
              <label key={s.id} className="flex items-start gap-2.5 rounded-xl border border-hairline p-2.5 hover:bg-surface-2">
                <input type="checkbox" className="mt-0.5 size-4 accent-[var(--accent)]" checked={scopes.includes(s.id)} onChange={(e) => setScopes((x) => (e.target.checked ? [...x, s.id] : x.filter((y) => y !== s.id)))} />
                <span>
                  <b className="block text-[13px] font-medium text-ink">{s.title}</b>
                  <span className="text-xs text-muted">{s.about}</span>
                </span>
              </label>
            ))}
          </fieldset>
          {error && (
            <p className="text-[13px] text-error" role="alert">
              {error}
            </p>
          )}
          <button type="submit" hidden />
        </form>
      )}
    </Dialog>
  );
}
