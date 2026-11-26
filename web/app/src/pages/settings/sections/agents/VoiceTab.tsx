// An agent's Voice tab: what it hears with (and the languages it listens for)
// and what it speaks with (classic agentVoiceTab, agentLangHtml).

import { Ear, Plus, SpeakerHigh, X } from '@phosphor-icons/react';
import { useId, useState } from 'react';
import { Button, Input } from '../../../../components/ui';
import { useSettings } from '../../draft';
import { agentLangs, setLangs, STT_LANGS, type Agent } from './model';
import { Rules } from './Rules';
import { editAgent } from './shared';

/** Hearing and speaking for agent `i`. */
export function VoiceTab({ i, a }: { i: number; a: Agent }) {
  return (
    <div className="grid gap-4 xl:grid-cols-2">
      <Rules i={i} a={a} task="stt" icon={<Ear size={16} />} title="Hearing" about="The transcriber, then the ones tried when it fails.">
        <Languages i={i} a={a} />
      </Rules>
      <Rules i={i} a={a} task="tts" icon={<SpeakerHigh size={16} />} title="Speaking" about="The voice it answers in, then the ones tried when it fails. Every rule needs a voice." />
    </div>
  );
}

const langName = (c: string) => STT_LANGS.find(([k]) => k === c)?.[1];

/** The languages it listens for: chips, and a box offering the quick picks as you type a code. */
function Languages({ i, a }: { i: number; a: Agent }) {
  const { cfg } = useSettings();
  const id = useId();
  const [text, setText] = useState('');
  const now = agentLangs(cfg, a);
  const add = () => {
    const c = text.trim();
    if (c && !now.includes(c)) editAgent(i, (x) => setLangs(x, [...now, c]));
    setText('');
  };
  return (
    <div className="grid gap-1.5 border-t border-hairline pt-3">
      <label htmlFor={id} className="text-[13px] font-medium text-ink-2">
        Languages it listens for
      </label>
      {now.length ? (
        <ul className="flex flex-wrap gap-1.5" aria-label="Languages it listens for">
          {now.map((c, n) => (
            <li key={c} title={c} className="inline-flex h-7 max-w-full items-center gap-1 rounded-full bg-surface-2 pl-3 pr-1 text-[13px] text-ink-2">
              <span className="truncate">{langName(c) ?? c}</span>
              <button type="button" aria-label={`Remove ${langName(c) ?? c}`} onClick={() => editAgent(i, (x) => setLangs(x, now.filter((_, k) => k !== n)))} className="grid size-5 place-items-center rounded-full text-muted hover:bg-surface-3 hover:text-ink">
                <X size={12} />
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-xs text-muted">None: it guesses (it may write Assamese in another script).</p>
      )}
      <form
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <Input id={id} list={`${id}-list`} spellCheck={false} maxLength={20} placeholder="A language code, e.g. as-IN" value={text} onChange={(e) => setText(e.target.value)} />
        <Button type="submit" icon={<Plus size={14} />} disabled={!text.trim()}>
          Add
        </Button>
      </form>
      <datalist id={`${id}-list`}>
        {STT_LANGS.filter(([c]) => !now.includes(c)).map(([c, n]) => (
          <option key={c} value={c}>
            {n}
          </option>
        ))}
      </datalist>
    </div>
  );
}
