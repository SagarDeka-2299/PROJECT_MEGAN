# VESPER 🤖

**VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**

A real-time, full-duplex voice assistant in Rust + Tokio: a supervised cascade
(VAD → ASR → end-of-turn gate → LLM → TTS → speaker). The only local models
are **Silero VAD** and, once you enroll your voice, a **CAM++ speaker check**
that replaces it; speech-to-text, the turn judge, the LLM and text-to-speech
are providers (OpenAI-compatible, Deepgram, Fish Audio, ElevenLabs) picked in
the config.

- 🧱 **Layered**: a backend-agnostic core library (`vesper`), one crate per
  backend, and a backbone daemon (`vesperd`) with two separate front-ends: a
  TUI for this machine and a web app for any machine.
- ⚡ **Barge-in that can't be missed**: interruption is a level-triggered
  epoch, and every turn runs as its own cancellable task.
- 🧠 **System 1 + system 2**: a small, fast *turn judge* decides on every pause
  whether the user is done. Done → the main LLM starts without waiting for the
  silence timer. Not done → after a little more quiet, a pre-voiced
  backchannel ("Mm-hmm.") plays — as a turn the user can cut like any speech.
- 🗣️ **Your voice only**: enroll a recording and only your voice starts turns,
  interrupts, and reaches speech-to-text.
- 📚 **Context engine**: pluggable context sources assembled under a token
  budget; history keeps what the user *heard*, not what was generated.
- 🛡️ **Resilient**: per-call deadlines, retries, provider failover, stage
  supervision and a stall watchdog.
- 🎙️ **Real-time-safe audio**: device callbacks never lock, allocate or log;
  the OS or WebRTC cancels VESPER's own voice.
- 📡 **WebRTC calls**: the browser talks to VESPER over Opus/UDP (ICE-lite,
  signalled on the WebSocket), with the WebSocket as the automatic fallback.
- ☎️ **Phone calls**: inbound and outbound through one telephony interface,
  Twilio behind it ([docs/telephony.md](docs/telephony.md)).
- 🤝 **Agents**: other agents use VESPER over **MCP** (`/mcp`) and **A2A**
  (`/a2a`), with scoped tokens; VESPER asks A2A agents as tools
  ([docs/agents.md](docs/agents.md)).
- 📈 **Learns from every call**: after a call, durable background jobs
  measure it, read the caller's mood line by line (System 1), analyse it and
  reflect on it (System 2), keeping a decision graph of what changed and why;
  the lessons it keeps (the playbook) go into every call's prompt.
- 🔐 **Accounts on a server**: a sign-in portal starts a separate `vesperd`
  for each signed-in user, so calls, history, voice and recordings never mix;
  one script sets up a Linux server ([🐧 Server setup](#-server-setup-linux)).

---

## 🗂️ Layout

```
Cargo.toml                    workspace: one dependency table, MSRV 1.87
src/                          ── vesper (core library) ──────────────────────
├── traits/                   one contract per task (VAD, STT, TurnJudge, LLM, TTS)
├── session/                  NexusSession::awaken → SessionIo · Director · supervisor
├── stages/                   frame · pulse · scribe · oracle · chorus · echo · fillers · ledger
├── context/                  ContextEngine · pluggable sources · assembly · summary · recall · charter
├── resilience.rs             deadlines · retries · provider failover
├── interrupt/halt.rs         barge-in epoch + kill switch
├── events.rs                 bounded SessionEvent stream + Phase
├── observe.rs                Observer: events → serialisable Snapshot, fanned out
├── audio/                    PCM utils · Clause sentence splitter · band-limited resampler
├── config.rs · error.rs      Spec (validated) · Fault + transient classification
└── model_path.rs             runtime model resolver (resolve_model!)
tests/session.rs              end-to-end orchestration tests
crates/
├── vesperd/                  the backbone daemon: config, history, factory, calls, audio; two doors
├── vesper-cli/               `vesper`, the TUI — a client of vesperd over a Unix socket
├── vesper-link/              shared by both: config, call records, the local (TUI) protocol
├── vesper-observe/           the remote protocol: calls over WebSocket (JSON + browser PCM)
├── vesper-http/ · vesper-trace/  every provider call through one client, recorded to SQLite
├── vesper-jobs/              durable background jobs: idempotent, leased, retried, crash-safe (SQLite)
├── vesper-insight/           call metrics, mood (System 1), analysis + reflection (System 2), decisions, trends
├── vesper-telephony/         phone calls: the Telephony trait, Twilio (REST, TwiML, signatures, media streams)
├── vesper-web/               the web pages, embedded (the built web app, else the classic page)
├── openai-compat/            STT · turn judge (system 1) · LLM · TTS · embeddings, OpenAI-compatible
├── deepgram/                 streaming STT (live WebSocket, batch fallback)
├── fish-audio/               streaming TTS with word timings and [emotion] / free-form cues
├── elevenlabs/               STT (Scribe) · TTS over the ElevenLabs API
├── vad-silero/               Silero v6 ONNX — the default VAD
├── vad-gate/                 CAM++ speaker check: the VAD once a voice is enrolled; enrollment
├── vesper-build/             build-time fetch (Silero copy, CAM++, ONNX Runtime; hash-pinned)
└── vesper-portal/            sign-in portal: accounts, one vesperd per signed-in user, proxy
web/app/                      the web app (React + TypeScript + Vite) → one self-contained web/dist/index.html
web/index.html                the classic web app (served at /classic)
web/login.html                the portal's sign-in page
deploy/setup-linux.sh         a Linux server from scratch: packages, build, models, account, HTTPS, run
```

Dependency direction is strictly one-way: backends depend only on `vesper`,
`vesperd` depends on everything, the TUI only on `vesper-link` (no audio, no
backends), and the core depends on no backend.

### Processes: one backbone, two front-ends

```
 this machine                                        any machine (trusted network)
 ┌──────────────┐  local protocol       ┌─────────┐  remote protocol   ┌─────────────────┐
 │ vesper (TUI) │◄─ NDJSON, Unix socket ►│ vesperd │◄─ JSON + PCM, WS ─►│ web/index.html  │
 │ human at the │   calls use THIS       │ backbone│   calls use the    │ in a browser    │
 │ terminal     │   machine's mic/spk    │         │   BROWSER's mic/spk│                 │
 └──────────────┘                        └─────────┘                    └─────────────────┘
```

`vesperd` owns everything stateful: the config file, call history, backends,
the one live call and its audio. The TUI and the web app are separate programs
that only ask it to do things; either can start, watch and end any call, and
each sees calls the other started. Pick what to build:

| Build | Command |
|---|---|
| everything (daemon with both doors + TUI) | `cargo build --release` |
| daemon, web door only | `cargo build --release -p vesperd --no-default-features --features remote,aec-vpio` |
| daemon, TUI door only | `cargo build --release -p vesperd --no-default-features --features local,aec-vpio` |
| TUI only (e.g. rebuilt without the daemon) | `cargo build --release -p vesper-cli` |
| sign-in portal (many users, see [🔐 Accounts](#-accounts-the-portal)) | `cargo build --release -p vesper-portal` |
| web app | `cd web/app && npm ci && npm run build` → `web/dist/index.html` (embedded by the next cargo build; without it the classic page is embedded) |
| browser calls over WebRTC | add `--features webrtc-calls` to vesperd (needs cmake: it builds libopus) |

How the turn judge decides (which model, which prompt) lives only in
`openai-compat`; the core sees a `TurnVerdict { complete, filler, nudge, repair }`.

---

## 🔄 How a turn flows

```
mic PCM ─► frame ─► pulse ──────► scribe ─────────────────┬──────────► oracle ──► turn task: compose ▸ LLM ▸ Clause
           (chunk)  (VAD, pause    (ASR ▸ turn judge)      │ timeout OR  (settle,        │ sentences
                     flush,         │                      │ complete    commit)         ▼
                     timeout)       │ not complete ▸ filler                        chorus (TTS ▸ resample)
                       │            └──► oracle: phrase turn (pre-voiced) ───────► echo (pacing, heard-ledger) ─► speaker PCM
                       └─► Halt::barge_in (epoch++)
```

1. **frame** re-cuts arbitrary mic chunks into fixed VAD frames.
2. **pulse** classifies speech (Silero, or the voice gate once a voice is
   enrolled) and pads each segment with `silence_timeout_ms` of audio before it and
   `speech_pad_after_ms` after it. A short pause (`pause_flush_ms`) sends the
   speech so far to ASR without ending the turn; `silence_timeout_ms` of
   silence sends the rest marked *end of turn*. Speech during an assistant
   turn holds it (see barge-in below).
3. **scribe** transcribes and merges segments into one query slot. The turn
   ends on **either** trigger — no AND gate:
   - **silence timeout** → the brain starts (the queue is FIFO, so every
     earlier segment is already transcribed);
   - **turn judge** (system 1), asked after each transcript with the
     conversation from the context engine: *complete* → the brain starts now;
     *not complete* → after `filler_after_ms` more quiet, its filler phrase
     goes to the oracle, which says it as a **phrase turn**. A ruling counts
     only if the user said nothing newer meanwhile; one made stale by the query
     changing under it (a false start's query coming back) is asked again.
4. **oracle** starts the turn as its own task: context engine ▸ **semantic
   cache** ▸ brain. An answer an external brain prepared for a question that
   *means* about the same is a candidate; **system 1** (the judge's model,
   `AnswerCheck`) decides whether it is **delivered as it is** (straight to the
   text queue, no LLM) or given to the LLM **as context**. No candidate: the
   LLM (system 2) answers on its own, streamed and split with `Clause`. It settles when the
   turn **completes**, is **interrupted** (aborted within a teardown
   deadline), or the session dies.
5. **chorus** synthesises sentences in order, coalescing short ones, and
   resamples to the output rate. A **phrase cache** (exact text → audio) plays
   repeats — fillers are voiced at call start — without a TTS call. **echo** paces audio at most `output_lead_ms`
   ahead of real time and records when each sentence becomes audible.
6. On barge-in the turn is aborted and the text and **playback queues are
   cleared**; the context engine commits only the **heard prefix**, plus the
   unspoken rest as a note. If nothing was heard yet, the query goes back to
   the slot and merges with what the user says next.

Every stage runs under the **supervisor**, which restarts a stage that panics.
A slow stage is never cut short: stages are joined by queues, so it only makes
its queue longer. Budgets end the session cleanly with `SessionEvent::Fatal`
instead of crash-looping.

### Half sentences and mumbling

With system 1 on, silence alone never ends a turn: it waits for the judge,
which rules on the words so far in one call and **picks every phrase from
the configured options** (never at random): **finished** → answer;
**unfinished** → its backchannel ("Mm-hmm.") once the user stays quiet for
`filler_after_ms` (1.2 s), and the turn stays open; quiet for
`nudge_after_ms` → the nudge it picked from `[judge] nudges` ("Are you
there?"); **unpronounceable nonsense** that fits nothing in the conversation →
the repair it picked from `[judge] repairs` ("Sorry?") and those words are
dropped. A repair is asked once in a row: unclear words right after one go to
the LLM anyway. "Mm-hmm", "hmm", odd but sayable words and words the
conversation calls for (a game, spelling) always pass. If the judge fails,
the silence ends the turn as before.

Fillers, nudges and repairs are **phrase turns** run by the oracle, so they
pause and cut exactly like a reply: talking over one drops it. They never
enter the conversation history, and one is dropped if VESPER is already busy.

### Barge-in that tells noise from words

A sound over the agent **pauses** it at once (the consumer drops its buffered
audio) but keeps the turn: what the user said is transcribed and system 1
decides, from the history, the heard and unspoken reply and the new words,
whether to continue. Continue (a cough, a door, "mm-hmm", or a question **the
rest of the reply already answers**) → the reply **resumes
`resume_rewind_ms` (default 1 s) before the cut**, never earlier than the
reply's start: audio already synthesised is resent (never synthesised twice)
and the ledger shifts the rest of the reply. Whatever the user said is not
dropped: it goes into the history **right after that reply** as an aside
(marked as said mid-answer, so the LLM does not answer it again). Otherwise it
is a real barge-in. `resume_after_noise = false` restores cancel-on-sound.
The pause waits for the verdict however long it takes.

Cutting the voice — a hold or a barge-in — **fades it out over 80 ms**
instead of stopping dead, on the device and in the browser.

Memory keeps exactly what was heard, **to the word**: Fish Audio streams word
timings with the audio (`/tts/stream/with-timestamp`), and a word counts as
heard once it finished playing. A TTS without timings falls back to a
proportional estimate, cut at a word.

The LLM is told which voice cues the primary TTS performs (`tag_guide`, from
`SpeechSynth::voice_tags`). Fish Audio's S2 models also follow **free-form
cues** (`[warm and happy]`, `[whispering, a little sad]`), anywhere in a
sentence, up to three per sentence; the tags are stripped from what is
remembered as heard.

### Your voice only (voice gate)

Enroll ~10 s of your voice — the web app's **Your voice** card (record or
upload, preview, save) or `e` on the TUI's home screen — and `vesperd` saves
it with its voiceprint in `<data dir>/vesper/voice/` and sets `[vad]
voiceprint`. From the next call the **voice gate** (`vad-gate`) replaces
Silero: every 0.25 s, CAM++ (3D-Speaker, "zh_en advanced") embeds the voiced
frames of the last 1.5 s and compares them with your voiceprint. Only steps
that match (`gate_threshold`, 0.36) count as speech, and only they reach
speech-to-text — the mic as it is, so your words are never distorted; other
people's voices start nothing. Speech is reported ~0.75 s late, which the
pre-roll covers. Forget the voice (web app or `x` on the TUI) to go back to
Silero. CAM++ needs ONNX Runtime ≥ 1.29 (earlier versions compute its
embeddings wrong); the build fetches 1.30, except on Intel Macs (1.23, the
last build for them — the gate is unreliable there).

### Resilience

| Mechanism | Where | Config |
|---|---|---|
| No deadlines (local models and providers alike): only the silence that ends a turn and the semantic cache lookup are timed | `resilience.rs` | `silence_timeout_ms`, `embed_timeout_ms` |
| Retry of transient failures (408/429/5xx, network) | `resilience.rs` | `retry_attempts`, `retry_backoff_ms` |
| Provider failover with cooldown (LLM only before the first token, so nothing is spoken twice) | `resilience.rs` | `[stt\|llm\|tts] fallbacks`, `provider_cooldown_ms` |
| System 1 (turn judge, answer checks) has no time limit; an error is asked again (3 tries), then VESPER does what it does without System 1 | `resilience.rs` | — |
| Live TTS: a whole reply over one session where the provider has one (`SpeechSynth::live`; Fish's WebSocket) — no wait between sentences, no word timings (the heard point is estimated); a voice that takes tokens (`streams_text`) gets each LLM token as it arrives, told to speak at each sentence's end; if it does not open or fails, the rest goes one request per sentence | `stages/chorus.rs`, `traits/speech_synth.rs` | `[tts] live` |
| A broken STT / LLM / TTS is said aloud: "There is something wrong with my hearing / brain / vocal cord." (voiced at start, so it plays even when the TTS broke) | `stages/{scribe,oracle,chorus}.rs` | — |
| Error budget: repeated failed turns end the call | `stages/mod.rs` | `max_consecutive_failures` |
| Voice isolation: Hush, then only the caller's voice goes on, to the VAD and to STT (VoxLock); told by the enrollment, or found by itself after 3 s of speech. If it breaks, the mic passes on | `vad-gate/src/isolate.rs` | `[vad] hush`, `isolate_voice` |
| Stage restart on a panic | `session/supervisor.rs` | `max_stage_restarts` |
| Bounded queues everywhere; telemetry is shed before lifecycle events | `events.rs`, `session/` | `*_queue_capacity` |

### Context engine

One actor per session (`context::ContextEngine`). It commits settled turns and
builds every prompt:

- **system block**: one section per `ContextSource`, in order: charter ▸ your
  `system_instruction` ▸ session overlay ▸ *your own sources* ▸ rolling summary
  ▸ recalled excerpts ▸ interruption note
- **messages**: recent turns (oldest trimmed to `compose_budget_tokens`) ▸ the
  current query
- **history()**: the same without a current query, for the turn judge

Add a source (user profile, retrieved documents, device state…) by
implementing `ContextSource` and passing it to `ContextEngine::spawn_with`.
LLMs are stateless, so a fallback provider sees the exact same context.
Summarisation runs off the actor loop and a failed summary loses nothing;
`[llm.summarizer]` can point it at a cheaper model.

### External agents (`Director`)

A background agent (a slow thinker, a tool runner, an app) steers a live call
through `SessionIo::director`:

| call | effect | starts |
|---|---|---|
| `interrupt()` | cuts the assistant off exactly like a user barge-in (heard prefix remembered) | now |
| `insert_event(text)` | the LLM answers the event as a turn of its own | as soon as the current answer is **generated** |
| `insert_speech(text)` | spoken verbatim (TTS only) | once the current answer is **delivered** |
| `insert_sound(pcm, rate)` | played as-is | once the current answer is **delivered** |
| `cache_answer(question, answer)` | teaches the brain's semantic cache | now |
| `clear_cache()` | empties it | now |

Inserts never cut into what is playing, never talk over the user (the user's
turn goes first) and run in order. To make one take over *now*, call
`interrupt()` first: the delivery in progress (an insert too) is dropped, and
queued inserts are kept. Every step is an event (`insert_queued`,
`insert_started`, `insert_delivered`, `insert_dropped`, `agent_interrupt`), so
the agent can follow its requests; the TUI shows them as `agent` lines.

### Observability

`vesper::Observer` sits between a session and its consumers. It stamps every
`SessionEvent` and folds the stream into a `Snapshot` of *now*: the phase, who
is talking, each stage's state, the judge's last ruling, counters, and the last
turn's latencies (**response** = user stopped → first reply audio, split into
turn detect · ASR · LLM first token · first audio). `vesperd` streams it to
both front-ends: the TUI over the **local protocol** (`vesper-link::local`:
NDJSON over a `0600` Unix socket at `<data dir>/vesper/vesperd.sock`), and
any machine over the **remote protocol** (`vesper-observe`):

```toml
[remote]
listen = "0.0.0.0:7878"        # ws://… — "127.0.0.1:7878" for this machine only
control = true                 # also start calls and accept Director commands
```

**No auth**: anyone who can reach the port sees transcripts and can drive
calls, so open it beyond loopback only on a trusted network.

The **web app** is `web/index.html`, a standalone file: copy it to any machine
and open it, then type vesperd's address (`host:7878`) in its header (or pass
`?backbone=host:7878`). It shows the phase orb, both voices' waveforms, every
pipeline stage, the conversation as it streams and per-turn latency, and (with
`control`) **Start call** — the call runs on *that browser's* mic and speaker
— plus end, interrupt, insert and cache. Browsers only give a page the mic on
a secure origin, so open it as a local file or from `localhost`
(`python3 -m http.server -d web 8080`), or serve it over HTTPS (then vesperd
needs a WSS proxy in front). A page opened mid-call gets the conversation so far.

Frames are tagged by `kind`: `hello` (`control`), `idle`, `call_started`
(`audio`: the PCM rates, only to the client whose call it is), `snapshot`
(≤10 Hz), `event` (`{seq, t_ms, event: {type, data}}`), `call_ended`, and
`ack` / `error` for commands (or notices, e.g. why a call could not start).
During its own call a client sends its mic as binary frames (i16 LE mono at
`input_rate`) and gets the reply back the same way, paced in real time; on
`barge_in` it drops what it has queued; closing the socket ends the call.
With `control` on, a client starts / ends calls and drives the `Director`:

```json
{"op": "start_call"}
{"op": "end_call"}
{"op": "interrupt"}
{"op": "insert_event",  "text": "The taxi has arrived."}
{"op": "insert_speech", "text": "Your order is confirmed."}
{"op": "insert_sound",  "pcm_base64": "<i16 LE mono>", "sample_rate": 16000}
{"op": "cache_answer",  "question": "When does the shop open?", "answer": "At nine."}
{"op": "clear_cache"}
{"op": "enroll",        "pcm": "<base64 i16 LE mono, 16 kHz>"}
{"op": "forget_voice"}
```

The enrollment's answer is a `voice` frame (`{enrolled, seconds}`), also sent
on connect; the saved recording is served at `/voice/enroll.wav`.

The semantic cache needs `[cache] enabled = true` (embeddings over the
OpenAI-compatible `/embeddings`); with the judge on, its model is the system 1
that decides as-is vs as context (without it, cached answers only ever reach
the LLM as context). `semantic_cache_threshold` (0.5) only admits candidates:
with `text-embedding-3-small`, paraphrases score about 0.65–0.75 and
related-but-different questions about 0.5, and system 1 sorts those out.

`scripts/slow-brain.mjs` is a ready slow brain: after every reply it asks a
model (default `qwen/qwen3.8-flash` on OpenRouter) for the user's likely next
questions and caches spoken-style answers:

```bash
OPENROUTER_API_KEY=… node scripts/slow-brain.mjs
```

Clients stay connected across calls.

---

## 🚀 Quick start

```bash
cp config.example.toml config.toml
```

Paste an API key under `[providers.openai]` (or point the tasks at another
provider), then start the backbone and, in another terminal, the TUI:

```bash
cargo run --release -p vesperd
```

```bash
cargo run --release -p vesper-cli
```

For the web app, set `[remote] listen` and open `web/index.html`.

The build copies the Silero model and fetches CAM++ and the ONNX Runtime
library they run on into `~/.cache/vesper-models` (size + SHA-256 checked,
never embedded in the binary). Nothing else is downloaded.

| Env var | Effect |
|---|---|
| `VESPER_CONFIG` | config file path (read by `vesperd`) |
| `VESPER_SOCKET` | the local door's socket (both `vesperd` and `vesper`) |
| `VESPER_MODEL_CACHE_DIR` | where the build puts Silero, CAM++ + ONNX Runtime |
| `VESPER_SKIP_MODEL_FETCH=1` | skip the fetch (fast `cargo check` / CI) |
| `VESPER_MODEL_DIR` | extra runtime search dir (also `<exe dir>/models/`) |
| `ORT_DYLIB_PATH` | use your own ONNX Runtime |

```bash
cargo run -p vesperd -- --check-config
```

```bash
VESPER_SKIP_MODEL_FETCH=1 cargo test --workspace
```

`vesperd` logs to stderr; the TUI to `<data dir>/vesper/vesper.log`
(`RUST_LOG=debug` for more). `vesperd` stops cleanly on Ctrl-C / SIGTERM.

**Headless calls** (demos, end-to-end checks without a microphone): a call on
the daemon machine's audio hears WAV files instead of the mic, each followed by `VESPER_MIC_GAP_MS`
(default 7000) of silence; replies are paced and metered but not played.

```bash
say -o q.wav --data-format=LEI16@16000 "What is the tallest mountain?"
VESPER_MIC_FILE=q.wav cargo run -p vesperd
```

### Echo cancellation (full duplex)

The mic stays open while VESPER speaks, so barge-in works mid-sentence. Web
calls use the browser's own echo cancellation (headphones help); on the
daemon machine:
- **macOS default (`aec-vpio`)**: the VoiceProcessingIO unit owns mic and
  speaker and removes VESPER's voice in the OS.
- **Elsewhere**: cpal streams, optionally with WebRTC AEC3 (`aec-webrtc`, needs
  meson + ninja). The reference is fed as audio enters a shallow (~100 ms)
  playback ring, so it lines up with what actually plays.

Either way, device callbacks only touch lock-free rings.

---

## 🔐 Accounts: the portal

`vesperd` has no accounts: it serves whoever reaches it. To let several people
use one server, put **`vesper-portal`** in front. It does the sign-in, and for
each signed-in user it starts **their own `vesperd` process**; from then on
everything that user's browser asks goes to that process and no other.

```
 browser ──► vesper-portal ──┬─► vesperd (ann)  127.0.0.1:<port>  users/ann/
  /login /logout /           ├─► vesperd (bob)  127.0.0.1:<port>  users/bob/
  the rest: forwarded as is  └─► …              (started at sign-in, stopped at sign-out
                                                  or when the session runs out)
```

- **Accounts** are Gmail addresses (`your.name@gmail.com`, lower case).
  Passwords: 8–128 characters, no spaces, at least one capital, one small
  letter, one number and one symbol (the sign-up page ticks them off as you
  type; the portal checks again).
- **Sign-up** (`--signup`): a "Create one" link on the sign-in page; it stops
  once there are `--max-signups` accounts (default 5). `user add` ignores the cap.
- **Signing out signs you out on every device** and stops your `vesperd` (any
  call is ended and saved). A session that runs out (30 days) stops it too
  (checked every minute). Signing in again starts it again.
- **One account per inbox**: Gmail ignores dots and case, so
  `Ann.Smith@gmail.com` and `annsmith@gmail.com` are the same account (kept
  as `annsmith@gmail.com`); either spelling signs in.
- **Call time** (`--call-minutes-per-hour`, default 5): each user may call
  that long in any 60 minutes. A call is ended when it runs out ("That was
  your 5 call minutes for this hour."), and a new one is refused until some
  time frees up ("Try again in 12 min."). Calls where nothing was said count
  too. The portal writes it into each user's config as `[limits]
  call_minutes_per_hour` (vesperd's own setting; 0 = no limit).
- **Stored** in `<home>/auth.sqlite`: names, argon2id password hashes,
  sessions (a random token in an `HttpOnly`, `SameSite=Lax` cookie, `Secure`
  behind HTTPS; only its SHA-256 is stored; 30 days) and **every sign-in
  attempt** (time, name, IP, success). Five wrong passwords within 15 minutes
  lock that name for the rest of the window.
- **Each user's folder** `<home>/users/<name>/` (mode 700):
  `config.toml` — a copy of the portal's template, made at their first
  sign-in, minus anyone's enrolled voice (their own voice is saved into it
  later); `data/` — everything their `vesperd` keeps (history, call
  recordings, provider traces, cached answers, fillers, voice);
  `vesperd.log`.
- **Isolation is by process**: a user's `vesperd` listens on its own loopback
  port and only the portal forwards to it. Calls run in parallel, one per user.
- **Protections**: a request from another site cannot use a session
  (`Origin` must match `Host` for sign-in posts and WebSockets); pages refuse
  framing. The per-user ports are on `127.0.0.1`, so treat other OS accounts
  on the server as trusted.

```bash
vesper-portal user add ann.smith@gmail.com      # asks for the password, twice
vesper-portal user passwd ann.smith@gmail.com   # new password; signs her out everywhere
vesper-portal user remove ann.smith@gmail.com   # the account goes; her folder stays on disk
vesper-portal user list                         # accounts, created, last sign-in
```

`VESPER_PASSWORD=… vesper-portal user add …` skips the prompt (scripts).

| Portal setting | Flag / variable | Default |
|---|---|---|
| address | `--listen` / `VESPER_PORTAL_LISTEN` | `127.0.0.1:8080` |
| accounts + users' folders | `--home` / `VESPER_PORTAL_HOME` | `<data dir>/vesper-portal` |
| config new users start from | `--config` / `VESPER_PORTAL_CONFIG` | `./config.toml` |
| the daemon | `--vesperd` / `VESPER_PORTAL_VESPERD` | `vesperd` next to the portal |
| anyone may make an account | `--signup` / `VESPER_PORTAL_SIGNUP=1` | off (only `user add`) |
| sign-up stops at this many accounts | `--max-signups` / `VESPER_PORTAL_MAX_SIGNUPS` | `5` |
| each user's call time in any 60 minutes (0: no limit) | `--call-minutes-per-hour` / `VESPER_PORTAL_CALL_MINUTES_PER_HOUR` | `5` |
| accounts without that limit (comma-separated) | `--admin` / `VESPER_PORTAL_ADMIN` | none |
| keep a user's vesperd running this long after machines last used it | `--idle-minutes` / `VESPER_PORTAL_IDLE_MINUTES` | `30` |

**Machines** (agents, Twilio) reach a user's vesperd without a cookie at
`/u/<route>/…`, where `<route>` is the first 16 hex characters of
`sha256("vesper-route:" + name)` (the web app shows the URL). Only `mcp`,
`a2a`, `healthz`, `.well-known/agent-card.json` and `telephony/…` are
forwarded; vesperd checks agent tokens and Twilio signatures itself. Every
forwarded request carries `X-Forwarded-*` and `X-Vesper-Proxy`, so vesperd
never mistakes it for a local client. A user's vesperd keeps running while
machines use it or a call runs, even when nobody is signed in. `GET /healthz`
answers without auth.

Every `user` command needs the same `--home` as the running portal. Keep
`<home>` short (under ~60 characters): each user's `vesperd` puts a Unix
socket in it, and those paths are limited to about 100 characters.

Locally, after `cargo build -p vesperd -p vesper-portal`:

```bash
target/debug/vesper-portal user add you@gmail.com --home /tmp/vportal
```

```bash
target/debug/vesper-portal --listen 127.0.0.1:8090 --home /tmp/vportal --config config.toml --vesperd target/debug/vesperd
```

Then open http://localhost:8090. The web app served by the portal talks to
its own host; opened directly (`web/index.html`, no portal) it still dials
any `vesperd` as before.

---

## 🐧 Server setup (Linux)

One script does everything on Debian / Ubuntu (Fedora and other `dnf`
systems also work for the build): [`deploy/setup-linux.sh`](deploy/setup-linux.sh).
It is safe to run again: it skips what is done, and after a `git pull` it
rebuilds and reinstalls.

### What you need

- A Linux machine (x86-64 or ARM64), 2+ CPU cores, 4 GB RAM (the first build
  is the heaviest part), about 6 GB free disk during the build (~200 MB after
  `CLEAN=1`).
- `sudo` (for system packages, and for Caddy if you use a domain).
- Your API keys for the providers in your config.
- For anyone to talk from a browser: **HTTPS**. Browsers only open the mic on
  HTTPS pages (or `localhost`). Either point a domain at the server (`A`
  record → its IP, ports 80 and 443 open) and pass `DOMAIN`, or use an SSH
  tunnel (below).

### Steps

```bash
git clone <your repo URL> vesper && cd vesper
```

```bash
tmux new -s vesper
```

```bash
./deploy/setup-linux.sh
```

The first run only creates `~/vesper/config.toml` (from
`config.example.toml`) and stops. Put your API keys in it (the
`[providers.*]` sections) and choose your providers, as on your own machine.
Leave `[vad] voiceprint` empty (each user enrolls their own voice) and
`[remote]` as it is (the portal sets each user's).

```bash
nano ~/vesper/config.toml
```

Then run it again, with your domain if you have one:

```bash
DOMAIN=vesper.example.com ./deploy/setup-linux.sh
```

It installs the system packages (C toolchain, `pkg-config`, ALSA headers,
`python3-venv`), installs Rust with `rustup` if missing, builds `vesperd`
(web door + voice splitter) and `vesper-portal`, and installs them into
`~/vesper/bin`. The build also fetches ONNX Runtime and the CAM++ / filler
models into `~/vesper/models` (size and SHA-256 checked). It makes the voice
splitter model (Conv-TasNet) in a temporary Python environment and deletes
the environment (about 1–2 GB) straight after; only the 20 MB `.onnx` stays.
If that step fails, VESPER runs without splitting voices and the next run
retries. It asks for the first account's Gmail address and password (not with `SIGNUP=1`), sets up Caddy
for HTTPS when `DOMAIN` is set, and starts the portal, restarting it if it
ever stops.

Press **Ctrl-b d** to leave it running. `tmux attach -t vesper` brings it
back, and **Ctrl-c** there stops VESPER (every user's call is ended and saved).

| Variable | Effect | Default |
|---|---|---|
| `VESPER_HOME` | where everything lives | `~/vesper` |
| `DOMAIN` | HTTPS on this domain through Caddy (ports 80 + 443) | none |
| `LISTEN` | the portal's address | `0.0.0.0:8080`, or `127.0.0.1:8080` with `DOMAIN` |
| `ADMIN_USER`, `ADMIN_PASSWORD` | the first account (a Gmail address), without being asked | asked |
| `SIGNUP=1` | people make their own accounts on the sign-in page (they spend your API credits); no first account is asked for | off |
| `MAX_SIGNUPS` | sign-up stops at this many accounts | `5` |
| `CALL_MINUTES_PER_HOUR` | each user's call time in any 60 minutes (0: no limit) | `5` |
| `ADMIN_EMAIL` | accounts without that limit (comma-separated) | `sagardeka2299@gmail.com` |
| `CLEAN=1` | delete the Rust build folder afterwards (frees several GB; the next update builds from scratch) | keep |
| `SKIP_BUILD=1` | only run what is installed | build |

### Cloudflare Tunnel instead of Caddy

Run the script with `LISTEN=127.0.0.1:8080` and no `DOMAIN`, then point a
Cloudflare Tunnel at it: no inbound ports, HTTPS from Cloudflare. A quick
tunnel needs no account (the `https://….trycloudflare.com` address changes
whenever it restarts), e.g. in a second tmux window:

```bash
cloudflared tunnel --no-autoupdate --url http://127.0.0.1:8080
```

### No domain: SSH tunnel

Run the script without `DOMAIN`, then on your own computer:

```bash
ssh -L 8080:localhost:8080 <user>@<server>
```

Open http://localhost:8080. The browser treats it as local, so the mic works.
With `LISTEN=0.0.0.0:8080` (the default without a domain) the page is also
reachable on `http://<server>:8080`, but browsers will not open the mic
there. Set `LISTEN=127.0.0.1:8080` to keep it tunnel-only.

### What ends up where

```
~/vesper/
├── config.toml          the template every new user's config starts from (API keys; mode 600)
├── bin/                 vesperd, vesper-portal
├── models/              ONNX Runtime, CAM++, filler embedder, Conv-TasNet (the binaries look here)
├── portal.log           the portal's log
└── portal/
    ├── auth.sqlite      accounts, sessions, sign-in attempts
    └── users/<name>/    config.toml · data/ (history, recordings, traces, voice) · vesperd.log
```

### Updating and operating

Stop it (Ctrl-c in its tmux window), then in the clone:

```bash
git pull && ./deploy/setup-linux.sh
```

A changed
template only reaches **new** users; edit `~/vesper/portal/users/<name>/config.toml`
for an existing one (their `vesperd` reads it at its next start: sign out and
in).

- Backup: `~/vesper/portal/` (accounts and every user's data) and
  `~/vesper/config.toml`.
- Logs: `~/vesper/portal.log`; one user's: `~/vesper/portal/users/<name>/vesperd.log`
  (`RUST_LOG=debug` before the script for more).
- Firewall: with `DOMAIN`, only 80 and 443 need to be open (and SSH).

### Troubleshooting

| Symptom | Cause / fix |
|---|---|
| "Your VESPER could not start: … not a valid vesperd config" | the user's `config.toml` does not validate: `VESPER_CONFIG=<that file> ~/vesper/bin/vesperd --check-config` says why |
| "vesperd for X stopped at start" | read `~/vesper/portal/users/X/vesperd.log` |
| "path must be shorter than SUN_LEN" in a user's log | `VESPER_HOME` is too deep; use a shorter one |
| the page loads but Start call does nothing / no mic prompt | not HTTPS: use `DOMAIN` or the SSH tunnel |
| `--locked` build error about `Cargo.lock` | the clone is behind: `git pull` (the lock file must be committed) |
| "no voice split" in a user's log | the Conv-TasNet model is missing: run the script again (it retries) |
| Caddy cannot get a certificate | the domain's DNS must point at this server, ports 80 and 443 open |

---

## ⚙️ Configuration

See [`config.example.toml`](config.example.toml): every field, its default
and what it does. Unknown keys are rejected. A config that fails to load is
never overwritten; the TUI runs on defaults and says why.

- `[providers.<name>]` holds a `base_url` + `api_key`, defined once. Presets
  for OpenAI, Groq, OpenRouter, Gemini, Together and a local server ship in
  the defaults.
- `[stt]`, `[judge]`, `[llm]`, `[tts]` each pick `provider` + `model` (+ task
  options) and may list `fallbacks`.
- `[context] system_instruction` is **the** system prompt, for every LLM.
- The TUI's **Pipeline** screen edits every `[blueprint]` and `[context]`
  field, validated by the core before anything is saved.

---

## 🔌 Using the library

```rust
use std::sync::Arc;
use vesper::{context::{ContextConfig, ContextEngine}, traits::*, Backends, NexusSession, Spec};

let llm: Arc<dyn ThinkingEngine> = Arc::new(EchoLlm);
let context = ContextEngine::spawn(ContextConfig::default(), llm.clone())?;
let backends = Backends {
    vad: Arc::new(EnergyVad::default()),
    stt: vec![Arc::new(EchoStt)],                 // primary first, then fallbacks
    llm: vec![llm],
    tts: vec![Arc::new(SineSynth::default())],
    turn_judge: None,                              // Some(..) enables early end of turn + fillers
    embedder: None,                                // Some(..) enables the semantic answer cache
    answer_check: None,                            // Some(..): system 1 may deliver cached answers as-is
    store: None,                                   // Some(..): where cached answers live (default: in memory, per call)
    fillers: None,                                 // Some(..): the user\'s fillers keep the assistant talking
};
let (session, mut io) = NexusSession::awaken(Spec::default(), backends, context)?;
// io.input_tx  ← i16 LE mono mic PCM      io.output_rx → speaker PCM
// io.events_rx → SessionEvent (on BargeIn: drop any audio you still buffer)
session.decommission().await;
```

### The task contracts

| Trait | Method | Implemented by |
|---|---|---|
| `VoiceActivation` | `is_speech(&[f32]) -> Result<bool>`; `filter` (the audio Pulse uses, with verdicts), `report_ms` | `vad-silero`, `vad-gate::VoiceGate`, `EnergyVad` |
| `SpeechDecoder` | `transcribe(&[f32]) -> Result<Option<String>>`; `feed` / `discard` when streaming | `deepgram`, `openai-compat::OpenAiStt`, `elevenlabs` |
| `TurnJudge` | `judge(&history, user_said) -> Result<TurnVerdict { complete, filler, nudge, repair }>` | `openai-compat` (`DecisionJudge`, `OpenAiJudge`) |
| `AnswerCheck` | `fits` (cached answer as-is?), `resume` (go on with a paused answer?) | `openai-compat` (system 1) |
| `ThinkingEngine` | `generate(&ChatPrompt) -> Result<TokenStream>` (stateless) | `openai-compat::OpenAiLlm` |
| `SpeechSynth` | `synthesize` / `synthesize_stream`, `sample_rate_hz()`, `voice_tags()`, `free_form_tags()` | `fish-audio`, `openai-compat::OpenAiTts`, `elevenlabs` |

Mark retry-safe failures with `vesper::error::transient` (`http_error` does it
for 408/429/5xx).

---

## 🧭 Names

| Name | Backronym | Role |
|---|---|---|
| **VESPER** | Voice Exchange & Synchronous Perception-Expression Runtime | the whole runtime |
| **NexusSession** | Network of EXchanges Unifying Stages | one conversation |
| **Frame** | Frame Reassembly & Audio Metering Engine | input chunking |
| **Pulse** | Perceptual Utterance & Loudness Speech Estimator | VAD, pause flush, silence timer, barge-in |
| **Scribe** | Speech-to-Character Recognition & Inference Back-End | ASR + turn judge |
| **Verdict** | Voice End-of-turn Resolution & Dialogue-Initiation Controller | the `&` gate |
| **Oracle** | Online Reasoning And Conversational Language Engine | turn controller |
| **Chorus** | Character-to-Harmonic Output & Resynthesis Unit-System | TTS |
| **Echo** | Egress Conversion & Handoff Output | playback pacing |
| **Halt** | Handler for Asynchronous Lifecycle & Termination | barge-in epoch + kill switch |
| **Clause** | Chunked LLM-token Aggregation & Utterance Sentence Emitter | sentence splitter |
| **Spec** / **Fault** | System Parameter & Endpointing Configuration / Failure & Abnormal-state Unified Logging Type | config / errors |

---

## 🗺️ Roadmap

- [x] WebSocket / WebRTC transport
- [x] Phone calls (Twilio), agents over MCP and A2A, call insight and reflection
- [ ] Voice gate: adapt the voiceprint during a call; show its score live
- [ ] Durable store behind `Recall` / a retrieval `ContextSource` (vector / graph)
- [ ] OpenTelemetry per-stage latency metrics

## 📜 License

MIT
