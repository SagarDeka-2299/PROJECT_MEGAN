// The Modules editor (Prompts): what each module gives prompts. VESPER's own
// values are shown read only; the agent's properties each have a kind and a
// default, and an option (the model or voice in use, a flow, a tool) may set
// its own (classic ModuleCard, modDefsHtml, modItemHtml, modField, ChipsEdit).

import { ArrowCounterClockwise, LockSimple, PencilSimple, Plus, PuzzlePiece, Trash } from '@phosphor-icons/react';
import { useEffect, useState } from 'react';
import { Button, Card, CardBody, IconButton, Input, Select, Textarea, cn } from '../../components/ui';
import { TemplateBox } from '../../features/template/TemplateBox';
import { VAR_KINDS, type TplScope } from '../../features/template/members';
import { connection } from '../../lib/connection';
import { draft } from './draft';
import { MODULE_TITLES, addProperty, currentItem, itemLabel, moduleNames, moduleProps, parseList, removeProperty, renameProperty, setKind, setValue, toggleOwn } from './modules';
import { CardHeader, StringList } from './parts';

const kindLabel = (k?: string) => VAR_KINDS.find(([x]) => x === (k || 'text'))?.[1] || 'Text';
const typeOf = (v: unknown) => (Array.isArray(v) ? 'list' : typeof v === 'number' ? 'number' : typeof v === 'boolean' ? 'boolean' : v && typeof v === 'object' ? 'map' : 'text');
const shown = (v: unknown) => {
  if (v == null || v === '') return '—';
  const t = typeof v === 'object' ? JSON.stringify(v) : String(v);
  return t.length > 90 ? `${t.slice(0, 90)}…` : t;
};

/** A value of a kind, edited in the fitting control: a template box for text, chips for a list. */
export function ValueField({ kind = 'text', value, onChange, label, scope }: { kind?: string; value: string; onChange: (v: string) => void; label: string; scope: TplScope }) {
  if (kind === 'number') return <Input type="number" step="any" aria-label={label} value={value} onChange={(e) => onChange(e.target.value)} />;
  if (kind === 'boolean')
    return (
      <Select aria-label={label} value={value === 'true' ? 'true' : 'false'} onChange={(e) => onChange(e.target.value)}>
        <option value="true">Yes</option>
        <option value="false">No</option>
      </Select>
    );
  if (kind === 'list')
    return (
      <StringList
        label={label}
        max={400}
        items={parseList(value).map((x) => (x && typeof x === 'object' ? JSON.stringify(x) : String(x)))}
        onChange={(items) => onChange(JSON.stringify(items))}
        placeholder="New item"
      />
    );
  if (kind === 'map') return <MapField label={label} value={value} onChange={onChange} />;
  return <TemplateBox label={<span className="sr-only">{label}</span>} rows={Math.min(10, Math.max(2, value.split('\n').length))} value={value} onChange={onChange} scope={scope} />;
}

/** A map as JSON text, with a note while it isn't a map. */
function MapField({ label, value, onChange }: { label: string; value: string; onChange: (v: string) => void }) {
  let bad = '';
  try {
    const j = JSON.parse(value || '{}');
    if (!j || typeof j !== 'object' || Array.isArray(j)) bad = 'Must be a map: { … }';
  } catch {
    bad = 'Not valid JSON yet';
  }
  return (
    <div className="grid gap-1">
      <Textarea aria-label={label} rows={3} spellCheck={false} className="font-mono text-[12.5px]" placeholder='{"key": "value"}' value={value} onChange={(e) => onChange(e.target.value)} aria-invalid={bad ? true : undefined} />
      {bad && <small className="text-xs text-error">{bad}</small>}
    </div>
  );
}

/** Every module's values and properties, one module at a time. */
export function ModulesCard({ base, cfg, scope }: { base: any; cfg: any; scope: TplScope }) {
  const mods = moduleNames(base, cfg);
  const [open, setOpen] = useState(mods[0] || 'voice');
  const mod = mods.includes(open) ? open : mods[0];
  if (!mod) return null;
  return (
    <Card aria-label="Modules">
      <CardHeader
        icon={<PuzzlePiece size={16} />}
        title="Modules"
        subtitle="What prompts can say about each part of VESPER: @voice.guide, @llm.model… VESPER fills its own values; add properties of your own, and let a model or voice set its own value."
        actions={
          <Button size="sm" icon={<Plus size={14} />} onClick={() => draft.edit((c) => addProperty(c, mod))}>
            Property
          </Button>
        }
      />
      <CardBody className="grid gap-4">
        <div role="tablist" aria-label="Module" className="flex flex-wrap gap-1.5">
          {mods.map((m) => (
            <button
              key={m}
              type="button"
              role="tab"
              aria-selected={m === mod}
              onClick={() => setOpen(m)}
              className={cn('inline-flex h-8 items-center rounded-full border px-3 font-mono text-[13px] transition-colors', m === mod ? 'border-accent bg-accent-soft text-ink' : 'border-hairline text-ink-2 hover:bg-surface-2')}
            >
              @{m}
            </button>
          ))}
        </div>
        <ModuleEditor key={mod} mod={mod} base={base} cfg={cfg} scope={scope} />
      </CardBody>
    </Card>
  );
}

function ModuleEditor({ mod, base, cfg, scope }: { mod: string; base: any; cfg: any; scope: TplScope }) {
  const vals = base?.module_values?.[mod] || {};
  const autos: string[] = (base?.module_built_ins?.[mod] || []).filter((n: string) => n !== 'active');
  const props = moduleProps(cfg, mod);
  const item = currentItem(cfg, mod);
  const options: Record<string, Record<string, string>> = cfg?.modules?.[mod]?.options || {};
  const items = [...new Set([...(item ? [item] : []), ...Object.keys(options)])];
  return (
    <div role="tabpanel" aria-label={`@${mod}`} className="grid gap-4">
      <p className="text-xs text-muted">{`What prompts can say about ${MODULE_TITLES[mod] || mod}. Type @ in a value to use another.`}</p>
      {autos.length > 0 && (
        <ul className="grid gap-1.5 lg:grid-cols-2" aria-label="Filled by VESPER">
          {autos.map((n) => (
            <li key={n} className="flex min-w-0 flex-wrap items-center gap-2 rounded-xl bg-canvas-soft px-3 py-2">
              <code className="inline-flex items-center gap-1 font-mono text-[13px] text-ink">
                <LockSimple size={12} className="text-muted" aria-label="Filled by VESPER" />@{mod}.{n}
              </code>
              <span className="rounded-full bg-surface-2 px-2 py-0.5 text-[11px] text-muted">{kindLabel(typeOf(vals[n]))}</span>
              <span className="min-w-0 flex-1 truncate text-xs text-body" title={typeof vals[n] === 'string' ? vals[n] : undefined}>
                {mod === 'tools' && n === 'description' ? 'Each tool’s own' : Array.isArray(vals[n]) ? vals[n].map(String).join(', ') || 'Empty' : shown(vals[n])}
              </span>
            </li>
          ))}
        </ul>
      )}
      <ul className="grid gap-3" aria-label="Properties">
        {props.map((p, i) => (
          <PropertyRow key={`${i}-${p.name}`} mod={mod} i={i} p={p} base={base} scope={scope} />
        ))}
        {!props.length && <li className="text-xs text-muted">No properties of its own yet.</li>}
      </ul>
      {props.length > 0 && items.length > 0 && (
        <div className="grid gap-2">
          <h3 className="text-[13px] font-medium text-ink-2">Own values</h3>
          {items.map((it) => (
            <OwnValues key={it} mod={mod} item={it} inUse={it === item} own={options[it] || {}} props={props} scope={scope} />
          ))}
        </div>
      )}
    </div>
  );
}

/** One property: its name (renamed everywhere it is named), kind and default value. */
function PropertyRow({ mod, i, p, base, scope }: { mod: string; i: number; p: { name: string; kind?: string; value: string }; base: any; scope: TplScope }) {
  const fixed = p.name === 'guide';
  const [name, setName] = useState(p.name);
  useEffect(() => setName(p.name), [p.name]);
  const rename = () => {
    if (name === p.name) return;
    let r: { error?: string; count: number } = { count: 0 };
    draft.edit((c) => {
      r = renameProperty(c, base, mod, i, name);
    });
    if (r.error) {
      setName(p.name);
      connection.notify(r.error, 'error');
    } else if (r.count) connection.notify(`Renamed in ${r.count} ${r.count === 1 ? 'place' : 'places'}`, 'info');
  };
  const remove = () => {
    let why: string | null = null;
    draft.edit((c) => {
      why = removeProperty(c, mod, i);
    });
    if (why) connection.notify(why, 'error');
  };
  return (
    <li className="grid gap-2 rounded-xl border border-hairline p-3">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <code className="flex min-w-0 flex-1 items-center font-mono text-[13px] text-ink">
          <span className="shrink-0 text-muted">@{mod}.</span>
          {fixed ? (
            'guide'
          ) : (
            <Input
              aria-label={`Name of @${mod}.${p.name}`}
              spellCheck={false}
              className="h-8 min-w-0 flex-1 font-mono text-[13px]"
              value={name}
              onChange={(e) => setName(e.target.value.toLowerCase().replace(/[^a-z0-9_]/g, ''))}
              onBlur={rename}
              onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()}
            />
          )}
        </code>
        {fixed ? (
          <span className="rounded-full bg-surface-2 px-2 py-0.5 text-[11px] text-muted">Text</span>
        ) : (
          <Select aria-label={`Kind of @${mod}.${p.name}`} className="h-8 w-auto text-[13px]" value={p.kind || 'text'} onChange={(e) => draft.edit((c) => setKind(c, mod, i, e.target.value))}>
            {VAR_KINDS.map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
          </Select>
        )}
        {!fixed && <IconButton size="sm" label={`Delete @${mod}.${p.name}`} icon={<Trash size={14} />} onClick={remove} />}
      </div>
      <ValueField kind={p.kind} label={`Value of @${mod}.${p.name}`} value={p.value} scope={scope} onChange={(v) => draft.edit((c) => setValue(c, mod, p.name, '', v))} />
    </li>
  );
}

/** One option's values (the model or voice in use, or one that set its own): its own, or the default. */
function OwnValues({ mod, item, inUse, own, props, scope }: { mod: string; item: string; inUse: boolean; own: Record<string, string>; props: { name: string; kind?: string; value: string }[]; scope: TplScope }) {
  return (
    <section aria-label={`For ${itemLabel(item)}`} className="grid gap-2 rounded-xl bg-canvas-soft p-3">
      <h4 className="flex min-w-0 items-center gap-2 text-[13px] font-medium text-ink">
        <span className="truncate">{`For ${itemLabel(item)}`}</span>
        {inUse && <span className="shrink-0 rounded-full bg-accent-soft px-2 py-0.5 text-[11px] text-accent">in use</span>}
      </h4>
      {props.map((p) => {
        const set = p.name in own;
        return (
          <div key={p.name} className="grid gap-1.5">
            <div className="flex min-w-0 items-center gap-2">
              <code className="min-w-0 flex-1 truncate font-mono text-xs text-ink-2">
                @{mod}.{p.name}
              </code>
              <Button size="sm" variant="ghost" icon={set ? <ArrowCounterClockwise size={14} /> : <PencilSimple size={14} />} onClick={() => draft.edit((c) => toggleOwn(c, mod, p.name, item))}>
                {set ? 'Reset' : 'Set its own'}
              </Button>
            </div>
            {set ? (
              <ValueField kind={p.kind} label={`@${mod}.${p.name} for ${itemLabel(item)}`} value={own[p.name]} scope={scope} onChange={(v) => draft.edit((c) => setValue(c, mod, p.name, item, v))} />
            ) : (
              <pre className="max-h-24 overflow-auto whitespace-pre-wrap break-words font-mono text-xs text-muted">{p.value || 'empty'}</pre>
            )}
          </div>
        );
      })}
    </section>
  );
}
