# Connecting other agents to VESPER

VESPER speaks two agent protocols on its remote door:

| Protocol | Endpoint | For |
|---|---|---|
| **MCP** (Model Context Protocol, Streamable HTTP) | `<base>/mcp` | Claude Code, Codex, Antigravity, Grok, OpenClaw, Hermes, any MCP client |
| **A2A** (Agent2Agent v0.3, JSON-RPC) | `<base>/a2a`, card at `<base>/.well-known/agent-card.json` | agent frameworks (Google ADK, LangGraph, CrewAI…) and orchestrators |

`<base>` is:

- **behind the portal**: `https://<your domain>/u/<route>` — the web app shows it under Settings → Agent access (`/portal/me` returns it as `base_url`);
- **vesperd alone**: `[interop] public_url`, else the address of its `[remote] listen`, e.g. `http://127.0.0.1:7878`.

## Tokens

Make a token in the web app (Settings → Agent access). It is shown once; only its SHA-256 is kept (`<data dir>/agent-tokens.json`). Each token has scopes:

| Scope | Allows |
|---|---|
| `read` | status, call history, transcripts, analytics, the playbook, decisions |
| `calls` | steer the live call: say, tell, interrupt, end, teach an answer |
| `phone` | place phone calls (they cost money) |
| `learn` | add lessons, accept or revert decisions, ask for reflections |
| `tools` | make VESPER's own tools: list, test, save and delete them, connect MCP servers |

The machine's own MCP token (`mcp_token` next to the config, shown in the web app under Tools) works too and allows every scope.

Send it as `Authorization: Bearer vsp_…`. A client on the same machine as vesperd, with no proxy in between, may skip the token (`[interop] allow_loopback = true`); requests forwarded by the portal or any proxy never can.

## MCP clients

**Claude Code**

```bash
claude mcp add --transport http vesper <base>/mcp --header "Authorization: Bearer <token>"
```

**Any client that takes remote MCP servers as JSON**

```json
{ "mcpServers": { "vesper": { "type": "http", "url": "<base>/mcp", "headers": { "Authorization": "Bearer <token>" } } } }
```

**Clients that only run local (stdio) MCP servers** — through the `mcp-remote` bridge:

```json
{ "mcpServers": { "vesper": { "command": "npx", "args": ["-y", "mcp-remote", "<base>/mcp", "--header", "Authorization: Bearer <token>"] } } }
```

**Codex** (`~/.codex/config.toml`):

```toml
[mcp_servers.vesper]
command = "npx"
args = ["-y", "mcp-remote", "<base>/mcp", "--header", "Authorization: Bearer <token>"]
```

**Antigravity, Grok, OpenClaw, Hermes**: add VESPER in the client's MCP settings using the remote JSON form above, or the stdio form when the client only runs local servers. Check that client's documentation for where its MCP settings live.

### Tools

| Tool | Scope | What it does |
|---|---|---|
| `vesper_status` | read | the live calls (each with its id and agent) and whether phone calls are set up |
| `list_calls`, `get_call` | read | history with summary, outcome, quality, mood; one call's transcript and analysis |
| `get_analytics` | read | trends by hour/day/week/month, heatmap, emotions, topics, issues |
| `get_playbook`, `get_decisions`, `get_decision_graph` | read | the lessons VESPER follows, and why each change was made |
| `place_phone_call` | phone | call a number with instructions; `wait: true` returns the transcript and outcome |
| `say_in_call`, `tell_call`, `interrupt_call`, `teach_answer`, `end_call` | calls | steer a live call (`call_id`, else the newest) |
| `add_playbook_note`, `decide`, `reflect_on_call` | learn | teach VESPER, accept/revert decisions |
| `list_tools`, `test_tool`, `save_tool`, `delete_tool`, `add_mcp_server` | tools | write a tool (TypeScript on Deno, an HTTP endpoint, or an MCP server's), try it, save it |

Behind the portal, `https://<portal>/mcp/<user>` reaches the same endpoint as `/u/<route>/mcp`.

Resources: `vesper://status`, `vesper://playbook`, `vesper://analytics/week`, `vesper://jobs`, `vesper://calls/{call_id}`. Prompts: `brief_a_call`, `review_calls`.

## A2A agents

Point the agent at the card (`<base>/.well-known/agent-card.json`) and give it the token. Skills:

- **phone_call** — a long task: dialling → in the call → completed, with the transcript and the analysis as artifacts. `message/stream` streams each step; `tasks/cancel` hangs up.
- **call_insights** — questions about past calls, answered from the analytics.
- **live_call** — say / tell / interrupt / end in the call in progress.
- **playbook** — read the lessons, or add one.

A message may name its skill in a data part: `{"skill": "phone_call", "to": "+14155550123", "instructions": "Confirm Tuesday's appointment"}`. Plain text is routed by the LLM (or by simple rules without one).

## VESPER asking other agents

List A2A agents in `[interop] peers`; each becomes a tool `ask_<name>` the LLM can use during a call (Settings → Tools):

```toml
[interop]
peers = [{ name = "research", url = "https://agent.example.com/a2a", bearer_token = "…", description = "Looks things up on the web" }]
```
