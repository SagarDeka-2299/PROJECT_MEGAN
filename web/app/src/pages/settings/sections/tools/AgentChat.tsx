// The tool-making agent: say what VESPER should be able to do; it writes the
// tool, tests it and saves it, showing each step (classic cfgForm, onAgent).

import { ArrowCounterClockwise, FloppyDisk, ListBullets, PaperPlaneTilt, Play, Sparkle, Trash, WarningCircle, Wrench } from '@phosphor-icons/react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Button, Card, CardBody, IconButton, Spinner, Textarea, cn } from '../../../../components/ui';
import { CardHeader } from '../../parts';
import { STEP_WORDS, tools, useTools, type ChatItem } from './store';

const SUGGESTIONS = ['Make a tool that checks tomorrow’s weather for a city', 'Make a tool that converts between currencies', 'Which tools do I have, and do they work?'];

const STEP_ICONS: Record<string, ReactNode> = {
  list_tools: <ListBullets size={14} />,
  test_tool: <Play size={14} />,
  save_tool: <FloppyDisk size={14} />,
  delete_tool: <Trash size={14} />,
};

function Step({ s }: { s: Extract<ChatItem, { kind: 'step' }> }) {
  return (
    <details className={cn('group rounded-xl border px-3 py-2 text-[13px]', s.failed ? 'border-[color-mix(in_srgb,var(--error)_40%,var(--hairline))]' : 'border-hairline')}>
      <summary className="flex cursor-pointer list-none items-center gap-2 text-ink-2 [&::-webkit-details-marker]:hidden">
        <span className={s.failed ? 'text-error' : 'text-muted'} aria-hidden>
          {s.failed ? <WarningCircle size={14} /> : (STEP_ICONS[s.action] ?? <Wrench size={14} />)}
        </span>
        <span className="min-w-0 flex-1">{s.say}</span>
        {s.name && <code className="max-w-[40%] truncate rounded-md bg-surface-2 px-1.5 py-0.5 font-mono text-[11px]">{s.name}</code>}
      </summary>
      <p className="mt-2 text-xs text-muted">
        {s.failed ? 'Failed: ' : ''}
        {STEP_WORDS[s.action] ?? s.action}
      </p>
      <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-words font-mono text-[11.5px] text-ink-2">{s.result}</pre>
    </details>
  );
}

function Message({ who, children, error }: { who: 'you' | 'agent'; children: ReactNode; error?: boolean }) {
  return (
    <div className={cn('grid max-w-[85%] gap-0.5', who === 'you' ? 'justify-self-end' : 'justify-self-start')}>
      <span className={cn('text-[11px] font-medium text-muted', who === 'you' && 'text-right')}>{who === 'you' ? 'You' : 'Tool agent'}</span>
      <div className={cn('whitespace-pre-wrap break-words rounded-2xl px-3 py-2 text-sm', who === 'you' ? 'bg-accent-soft text-ink' : 'bg-surface-2 text-ink-2', error && 'text-error')}>{children}</div>
    </div>
  );
}

/** The chat with the tool-making agent. */
export function AgentChat() {
  const chat = useTools((s) => s.chat);
  const live = useTools((s) => s.live);
  const [text, setText] = useState('');
  const box = useRef<HTMLTextAreaElement>(null);
  const log = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = log.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [chat.length, live]);
  const send = () => {
    if (tools.ask(text)) setText('');
  };
  return (
    <Card>
      <CardHeader
        icon={<Sparkle size={16} />}
        title="Tool agent"
        subtitle="Say what VESPER should be able to do. It finds an endpoint or writes the code, tests it and saves it. It uses your LLM from Models."
        actions={chat.length > 0 && <IconButton size="sm" label="Start over" icon={<ArrowCounterClockwise size={14} />} disabled={!!live} onClick={() => tools.clearChat()} />}
      />
      <CardBody className="grid gap-3">
        <div ref={log} role="log" aria-label="Chat with the tool agent" aria-live="polite" className="grid max-h-[60vh] min-h-40 content-start gap-2.5 overflow-y-auto rounded-xl bg-canvas-soft p-3">
          {!chat.length && (
            <div className="grid place-items-center gap-2 py-6 text-center">
              <p className="font-display text-xl font-light text-ink-2">Make tools by chatting</p>
              <div className="flex flex-wrap justify-center gap-1.5">
                {SUGGESTIONS.map((s) => (
                  <button
                    key={s}
                    type="button"
                    onClick={() => {
                      setText(s);
                      box.current?.focus();
                    }}
                    className="rounded-full border border-hairline bg-surface px-3 py-1 text-xs text-ink-2 hover:bg-surface-2"
                  >
                    {s}
                  </button>
                ))}
              </div>
            </div>
          )}
          {chat.map((c, i) =>
            c.kind === 'step' ? (
              <Step key={i} s={c} />
            ) : (
              <Message key={i} who={c.kind} error={c.kind === 'agent' && c.error}>
                {c.text}
              </Message>
            ),
          )}
          {live && (
            <Message who="agent">
              <span className="inline-flex items-center gap-2 text-muted">
                <Spinner size={14} /> Working…
              </span>
            </Message>
          )}
        </div>
        <form
          className="flex items-end gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            send();
          }}
        >
          <Textarea
            ref={box}
            rows={1}
            aria-label="Message to the tool agent"
            placeholder="What should VESPER be able to do?"
            className="py-1.5"
            style={{ minHeight: 36 }}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault();
                send();
              }
            }}
          />
          <Button type="submit" variant="primary" icon={<PaperPlaneTilt size={14} />} disabled={!text.trim() || !!live}>
            Send
          </Button>
        </form>
      </CardBody>
    </Card>
  );
}
