// A tool's arguments as rows: a name, a type, what it is, whether it is
// required; lists and objects nest (classic ParamRows, ArgInputs, JsonBox).

import { Plus, Trash } from '@phosphor-icons/react';
import { useState } from 'react';
import { Badge, Button, IconButton, Input, Select, Switch, Textarea } from '../../../../components/ui';
import { StringList } from '../../parts';
import { PARAM_TYPES, paramExample, paramLabel, type Param, type ParamType } from './model';

const ITEM_TYPES: ParamType[] = ['string', 'number', 'integer', 'boolean', 'enum', 'object'];

/** A name edited in place, taken on blur or Enter (an empty or taken name goes back). */
function NameInput({ value, taken, onChange, label }: { value: string; taken: string[]; onChange: (v: string) => void; label: string }) {
  const [text, setText] = useState<string | null>(null);
  const commit = () => {
    const t = (text ?? value).trim();
    if (t && t !== value && !taken.includes(t)) onChange(t);
    setText(null);
  };
  return (
    <Input
      aria-label={label}
      spellCheck={false}
      className="min-w-0 flex-1 basis-32 font-mono text-[13px]"
      value={text ?? value}
      onChange={(e) => setText(e.target.value.replace(/\s/g, '_'))}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') (e.target as HTMLInputElement).blur();
        if (e.key === 'Escape') setText(null);
      }}
    />
  );
}

/** A tool's arguments, one row each (read only for an MCP tool). */
export function ParamRows({ params, onChange, readOnly, depth = 0 }: { params: Param[]; onChange: (ps: Param[]) => void; readOnly?: boolean; depth?: number }) {
  const set = (i: number, fn: (p: Param) => void) => {
    const ps = params.map((p) => ({ ...p }));
    fn(ps[i]);
    onChange(ps);
  };
  const fresh = (): Param => {
    let n = params.length + 1;
    while (params.some((p) => p.name === `arg_${n}`)) n++;
    return { name: `arg_${n}`, type: 'string', description: '', required: true };
  };
  if (readOnly && !params.length) return <p className="text-xs text-muted">No arguments.</p>;
  return (
    <div className="grid gap-2">
      {params.map((p, i) => (
        <div key={i} className="grid gap-2 rounded-xl border border-hairline bg-canvas-soft p-2.5">
          {readOnly ? (
            <div className="flex flex-wrap items-center gap-2">
              <b className="min-w-0 truncate font-mono text-[13px] font-medium text-ink">{p.name}</b>
              <Badge>{paramLabel(p)}</Badge>
              {!p.required && <Badge>optional</Badge>}
            </div>
          ) : (
            <div className="flex flex-wrap items-center gap-2">
              <NameInput label="Argument name" value={p.name} taken={params.filter((_, j) => j !== i).map((x) => x.name)} onChange={(to) => set(i, (o) => (o.name = to))} />
              <Select
                aria-label={`Type of ${p.name}`}
                className="w-auto min-w-0 flex-none"
                value={p.type}
                onChange={(e) =>
                  set(i, (o) => {
                    o.type = e.target.value as ParamType;
                    if (o.type === 'array') o.item ||= 'string';
                    if (o.type === 'object' || o.type === 'array') o.fields ||= [];
                  })
                }
              >
                {(Object.keys(PARAM_TYPES) as ParamType[]).map((k) => (
                  <option key={k} value={k}>
                    {PARAM_TYPES[k]}
                  </option>
                ))}
              </Select>
              <IconButton size="sm" label={`Delete ${p.name}`} icon={<Trash size={14} />} onClick={() => onChange(params.filter((_, j) => j !== i))} />
            </div>
          )}
          {readOnly ? (
            p.description && <p className="text-xs text-muted">{p.description}</p>
          ) : (
            <Textarea rows={1} className="min-h-9 py-1.5 text-[13px]" aria-label={`What ${p.name} is`} placeholder="What it is: the LLM fills it in by this" value={p.description} onChange={(e) => set(i, (o) => (o.description = e.target.value))} />
          )}
          {p.type === 'array' && !readOnly && (
            <label className="flex flex-wrap items-center gap-2 text-xs text-muted">
              Each item
              <Select className="h-8 w-auto text-[13px]" value={p.item || 'string'} onChange={(e) => set(i, (o) => ((o.item = e.target.value as ParamType), (o.fields ||= [])))}>
                {ITEM_TYPES.map((k) => (
                  <option key={k} value={k}>
                    {PARAM_TYPES[k]}
                  </option>
                ))}
              </Select>
            </label>
          )}
          {(p.type === 'enum' || (p.type === 'array' && p.item === 'enum')) &&
            (readOnly ? <p className="text-xs text-muted">One of: {(p.choices || []).join(', ') || 'none'}</p> : <StringList label="Choices" items={p.choices || []} onChange={(list) => set(i, (o) => (o.choices = list))} placeholder="Add a choice" />)}
          {(p.type === 'object' || (p.type === 'array' && p.item === 'object')) && depth < 3 && (
            <div className="border-l-2 border-hairline pl-2.5">
              <ParamRows params={p.fields || []} readOnly={readOnly} depth={depth + 1} onChange={(fs) => set(i, (o) => (o.fields = fs))} />
            </div>
          )}
          {!readOnly && <Switch label="Required" checked={!!p.required} onChange={(x) => set(i, (o) => (o.required = x))} />}
        </div>
      ))}
      {!readOnly && (
        <Button size="sm" variant="ghost" className="justify-self-start" icon={<Plus size={14} />} onClick={() => onChange([...params, fresh()])}>
          {depth ? 'Add a field' : 'Add an argument'}
        </Button>
      )}
    </div>
  );
}

/** A JSON value typed in a box (kept as typed until it parses). */
export function JsonBox({ value, onChange, label }: { value: unknown; onChange: (v: unknown) => void; label: string }) {
  const [text, setText] = useState(() => JSON.stringify(value));
  const [bad, setBad] = useState(false);
  return (
    <>
      <Textarea
        aria-label={label}
        rows={2}
        spellCheck={false}
        className="min-h-14 font-mono text-[12.5px]"
        value={text}
        aria-invalid={bad || undefined}
        onChange={(e) => {
          setText(e.target.value);
          try {
            onChange(JSON.parse(e.target.value));
            setBad(false);
          } catch {
            setBad(true);
          }
        }}
      />
      {bad && <p className="text-xs text-error">Not valid JSON yet.</p>}
    </>
  );
}

/** A test case's inputs, one control per argument. */
export function ArgInputs({ params, args, onChange }: { params: Param[]; args: Record<string, unknown>; onChange: (a: Record<string, unknown>) => void }) {
  const put = (k: string, v: unknown) => onChange({ ...args, [k]: v });
  if (!params.length) return <p className="text-xs text-muted">It takes no arguments.</p>;
  return (
    <div className="grid gap-2.5">
      {params.map((p) => {
        const v = args[p.name] as any;
        const label = (
          <span className="flex flex-wrap items-center gap-1.5 text-[13px] font-medium text-ink-2">
            <span className="font-mono">{p.name}</span>
            <span className="text-xs font-normal text-muted">
              {paramLabel(p)}
              {!p.required && ' · optional'}
            </span>
          </span>
        );
        if (p.type === 'boolean') return <Switch key={p.name} label={label} checked={!!v} onChange={(x) => put(p.name, x)} />;
        let input;
        if (p.type === 'enum')
          input = (
            <Select aria-label={p.name} value={v ?? ''} onChange={(e) => put(p.name, e.target.value)}>
              <option value="">Choose</option>
              {(p.choices || []).map((c) => (
                <option key={c} value={c}>
                  {c}
                </option>
              ))}
            </Select>
          );
        else if (p.type === 'number' || p.type === 'integer') input = <Input aria-label={p.name} type="number" step={p.type === 'integer' ? 1 : 'any'} value={v ?? ''} onChange={(e) => put(p.name, e.target.value === '' ? undefined : Number(e.target.value))} />;
        else if (p.type === 'array' || p.type === 'object') input = <JsonBox label={p.name} value={v ?? paramExample(p)} onChange={(x) => put(p.name, x)} />;
        else input = <Input aria-label={p.name} value={v ?? ''} placeholder={p.description} onChange={(e) => put(p.name, e.target.value)} />;
        return (
          <div key={p.name} className="grid gap-1">
            {label}
            {input}
          </div>
        );
      })}
    </div>
  );
}
