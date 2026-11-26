// Let a coding agent (Claude Code, Codex, Cursor…) make VESPER's tools: its MCP
// endpoint and the tool-making token, ready to paste (classic mcpUrl, drawConnect).

import { Check, Copy, Eye, EyeSlash, Terminal } from '@phosphor-icons/react';
import { useState } from 'react';
import { Card, CardBody, IconButton, cn } from '../../../../components/ui';
import { baseOf, useSuggestedBase } from '../../base';
import { CardHeader, Snippet, copy } from '../../parts';

/** The tool-making MCP endpoint at `base` (a vesperd's public base URL, or the portal's `/u/<route>`). */
export const mcpUrl = (base: string) => `${base.replace(/\/+$/, '')}/mcp`;

/** The line that adds VESPER to Claude Code. */
export const claudeLine = (url: string, token: string) => `claude mcp add --transport http vesper ${url} --header "Authorization: Bearer ${token}"`;

/** What to tell the coding agent, with what the tool should do at the end. */
export const CODING_PROMPT = `Use the "vesper" MCP server to give my voice agent VESPER a new tool (read its instructions first).
1. Call list_tools to see what it has.
2. Write it as a TypeScript code tool (kind "code"): send only "imports" (npm:/jsr: import lines, usually none) and "body" (the statements inside run(args): read args.<name>, set "result" to a short answer). VESPER writes the arguments' interface, the function head and the return from the tool's arguments and description. Set background: true if it is slow (the caller gets a task id; the result arrives later as an event).
3. Give it a clear description (VESPER's LLM picks tools by it) and a JSON Schema for its arguments.
4. Call test_tool with the tool and realistic example arguments; fix the body until the reply is right.
5. Save it with save_tool. It then shows in VESPER's Tools page.

The tool should: <say what it should do>`;

/** Text to paste; with `token`, the token is hidden until asked for (always copied whole). */
function CopyText({ label, text, token, prose }: { label: string; text: string; token?: string; prose?: boolean }) {
  const [shown, setShown] = useState(false);
  const [done, setDone] = useState(false);
  return (
    <div className="grid min-w-0 content-start gap-1.5">
      <span className="text-[13px] font-medium text-ink-2">{label}</span>
      <div className="flex min-w-0 items-start gap-1 rounded-xl border border-hairline bg-canvas-soft p-1 pl-3">
        <pre className={cn('min-w-0 flex-1 overflow-x-auto whitespace-pre-wrap py-1.5 text-[12.5px] leading-relaxed text-ink-2', prose ? 'break-words font-sans' : 'break-all font-mono')}>{shown || !token ? text : text.split(token).join('•'.repeat(12))}</pre>
        {token && <IconButton size="sm" label={shown ? 'Hide the token' : 'Show the token'} icon={shown ? <EyeSlash size={14} /> : <Eye size={14} />} onClick={() => setShown((x) => !x)} />}
        <IconButton
          size="sm"
          label={done ? 'Copied' : `Copy ${label}`}
          icon={done ? <Check size={14} /> : <Copy size={14} />}
          onClick={async () => {
            if (await copy(text)) {
              setDone(true);
              setTimeout(() => setDone(false), 1500);
            }
          }}
        />
      </div>
    </div>
  );
}

/** The card: endpoint, token, the Claude Code line, other clients, and the prompt. */
export function CodingAgent({ cfg }: { cfg: any }) {
  const suggested = useSuggestedBase();
  const token: string | undefined = cfg.mcp_token;
  const url = mcpUrl(baseOf(cfg.interop?.public_url || '', suggested.url));
  const local = /^https?:\/\/(127\.|localhost|\[::1\])/.test(url);
  return (
    <Card>
      <CardHeader icon={<Terminal size={16} />} title="Or use your coding agent" subtitle="Let Claude Code, Codex, Cursor or any MCP client make VESPER’s tools: add VESPER as an MCP server, then paste the prompt." />
      <CardBody className="grid gap-4">
        {!token ? (
          <p className="text-sm text-muted">Waiting for vesperd…</p>
        ) : (
          <>
            <div className="grid gap-3 sm:grid-cols-2">
              <Snippet label="MCP endpoint" text={url} hint={local ? 'This address works only on this computer.' : undefined} />
              <CopyText label="Token" text={token} token={token} />
            </div>
            <CopyText label="Claude Code: run in a terminal" text={claudeLine(url, token)} token={token} />
            <CopyText label="Cursor, VS Code and other MCP clients" text={JSON.stringify({ mcpServers: { vesper: { type: 'http', url, headers: { Authorization: `Bearer ${token}` } } } }, null, 2)} token={token} />
            <CopyText label="Then paste this prompt, with what the tool should do" text={CODING_PROMPT} prose />
            <p className="text-xs text-muted">The token lets any agent change your tools: keep it private.</p>
          </>
        )}
      </CardBody>
    </Card>
  );
}
