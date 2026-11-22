# Phone calls (Twilio)

VESPER answers incoming calls and places outgoing ones through Twilio. The call's audio travels over Twilio's bidirectional Media Stream (8 kHz μ-law over WebSocket), converted to and from the session's rates; a barge-in clears what Twilio has buffered, so VESPER stops at once on the phone too. Keys the caller presses reach the LLM as events.

## Set up

1. In Twilio, buy a number with Voice and note the **Account SID** and **Auth Token**.
2. In the web app, Settings → Phone: choose Twilio, paste the SID, token and number (E.164, `+14155550123`), and set the **public URL** of this VESPER:
   - behind the portal: the `/u/<route>` URL the web app shows (`https://<domain>/u/<route>`);
   - vesperd alone: the public `https://` address that reaches its `[remote] listen` (a reverse proxy with TLS in front).
3. In Twilio's console, set the number's **A call comes in** webhook to `<public URL>/telephony/twilio/voice` (HTTP POST). Outgoing calls report their progress to `<public URL>/telephony/twilio/status` by themselves.

Every webhook is checked against Twilio's `X-Twilio-Signature`; the media stream must also carry the one-time token VESPER put in the call's TwiML.

## Settings

| Setting | Effect |
|---|---|
| `inbound` | `answer` or `reject` incoming calls |
| `allow_from` | only these numbers may call in (empty: anyone) |
| `inbound_flow` | the call flow incoming calls follow |
| `greeting` | said as soon as a call connects |
| `max_minutes` | the longest phone call (on top of `[limits]`) |

A call that arrives while another is running is refused as busy (one call per user at a time).

## Outbound calls

From the web app (Settings → Phone → dial), from an MCP client (`place_phone_call`) or an A2A agent (`phone_call` skill). Give **instructions** — who VESPER calls for, the goal, what to ask and confirm — and optionally a greeting and a flow. After the call, the analysis (summary, outcome, mood) is available in History and to the agent that asked.

## Other providers

`crates/vesper-telephony` defines one `Telephony` trait (dial, hang up, connect, reject, verify webhooks) and a `PhoneCodec`; a new provider implements the trait and its media framing.
