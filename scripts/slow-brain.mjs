#!/usr/bin/env node
// The slow brain: an external agent on VESPER's agent bridge. It follows the
// call's transcript and, after every reply, asks a model for the questions the
// user is likely to ask next, then fills the semantic cache with ready answers
// (`cache_answer`), so system 1 can speak them without waiting for the LLM.
//
//   OPENROUTER_API_KEY=… node scripts/slow-brain.mjs [ws://127.0.0.1:7878]
//
// Needs `[observe] control = true` and `[cache] enabled = true`. Node >= 22
// (global WebSocket + fetch), no dependencies.

const URL_WS = process.argv[2] ?? 'ws://127.0.0.1:7878';
const KEY = process.env.OPENROUTER_API_KEY;
const MODEL = process.env.SLOW_BRAIN_MODEL ?? 'qwen/qwen3.8-flash';
const BASE = process.env.OPENROUTER_BASE_URL ?? 'https://openrouter.ai/api/v1';
const PREDICT = Number(process.env.SLOW_BRAIN_PREDICT ?? 3);
if (!KEY) throw new Error('set OPENROUTER_API_KEY');

const INSTRUCTIONS = `You are the slow, deliberate brain behind a real-time voice assistant.
Read the conversation and predict the ${PREDICT} questions the user is most likely to ask next.
For each, write the answer the assistant should speak: one to three short spoken sentences, plain words only
(no markdown, lists, emojis, URLs or symbols; numbers and units written as spoken). You may start a sentence with
one emotion tag from [laughs], [chuckles], [sighs], [whispers], [excited], [curious], [surprised], [happy], [sad],
[thoughtful], [warmly], [apologetic] when it fits. Skip anything you cannot answer reliably.
Reply with JSON only: {"items": [{"question": string, "answer": string}]}.`;

const log = (...a) => console.log(new Date().toISOString().slice(11, 19), ...a);

let turns = []; // {role, text}
let user = '';
let reply = '';
let busy = false;
let again = false;

async function predict(ws) {
  if (busy) return void (again = true);
  busy = true;
  try {
    const convo = turns.slice(-12).map((t) => `${t.role}: ${t.text}`).join('\n');
    const t0 = Date.now();
    const res = await fetch(`${BASE}/chat/completions`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${KEY}`, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        model: MODEL,
        messages: [{ role: 'system', content: INSTRUCTIONS }, { role: 'user', content: convo }],
        response_format: { type: 'json_object' },
        reasoning: { enabled: false },
        temperature: 0.3,
      }),
    });
    if (!res.ok) throw new Error(`${res.status} ${(await res.text()).slice(0, 200)}`);
    const text = (await res.json()).choices?.[0]?.message?.content ?? '';
    const items = JSON.parse(text.slice(text.indexOf('{'), text.lastIndexOf('}') + 1)).items ?? [];
    log(`🧠 ${items.length} predictions in ${Date.now() - t0} ms`);
    for (const { question, answer } of items) {
      if (!question?.trim() || !answer?.trim() || ws.readyState !== WebSocket.OPEN) continue;
      ws.send(JSON.stringify({ op: 'cache_answer', question, answer }));
      log(`   ↳ ${question}  →  ${answer}`);
    }
  } catch (e) {
    log('⚠️  prediction failed:', e.message);
  } finally {
    busy = false;
    if (again) (again = false), predict(ws);
  }
}

function onEvent(ws, { type, data }) {
  switch (type) {
    case 'user_transcript':
      user = `${user} ${data}`.trim();
      break;
    case 'gate_fired':
      if (user) turns.push({ role: 'user', text: user }), log('👤', user);
      user = '';
      break;
    case 'assistant_sentence':
      reply = `${reply} ${data}`.trim();
      break;
    case 'state':
      if (data === 'listening' && reply) {
        turns.push({ role: 'assistant', text: reply });
        log('🤖', reply);
        reply = '';
        predict(ws);
      }
      break;
    case 'cache_lookup':
      log(`🔎 cache ${data.route} (score ${data.score.toFixed(2)})${data.question ? ` for "${data.question}"` : ''}`);
      break;
  }
}

function connect() {
  const ws = new WebSocket(URL_WS);
  ws.onopen = () => log('🔌 connected to', URL_WS, 'model', MODEL);
  ws.onmessage = ({ data }) => {
    const f = JSON.parse(data);
    if (f.kind === 'call_started') (turns = []), (user = reply = ''), log('📞 call started');
    else if (f.kind === 'call_ended') log('📴 call ended');
    else if (f.kind === 'event') onEvent(ws, f.event);
    else if (f.kind === 'error') log('⚠️ ', f.message);
  };
  ws.onclose = () => setTimeout(connect, 1000);
  ws.onerror = () => {};
}

connect();
