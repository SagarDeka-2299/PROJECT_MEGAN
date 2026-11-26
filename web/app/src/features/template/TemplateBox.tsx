import { Eye, PencilSimple } from '@phosphor-icons/react';
import { useMemo, useState, type ReactNode } from 'react';
import { PromptBox } from '../flows/PromptBox';
import { previewParts, useTemplateCheck } from './check';
import { TPL_SNIPPETS, tplItems, tplKnown, tplLocals, tplMembers, type TplScope } from './members';

/**
 * A prompt box that takes templates: `@names` coloured, suggestions for the
 * variables and modules (and after `@name.` their fields and methods), the
 * engine's problems, and a preview of what it fills to now.
 */
export function TemplateBox({ label, value, onChange, scope, rows = 4, hint, placeholder, check = true, className }: { label: ReactNode; value: string; onChange: (v: string) => void; scope: TplScope; rows?: number; hint?: ReactNode; placeholder?: string; check?: boolean; className?: string }) {
  const [peek, setPeek] = useState(false);
  const items = useMemo(() => tplItems(scope), [scope]);
  const names = useMemo(() => tplKnown(scope), [scope]);
  const locals = tplLocals(value);
  const known = { has: (n: string) => names.has(n) || names.has(n.split('.')[0]) || locals.has(n.split('.')[0]) };
  const result = useTemplateCheck(value, scope.variables, check);
  const error = result?.failed ? result.text : null;
  return (
    <PromptBox
      label={label}
      value={value}
      onChange={onChange}
      rows={rows}
      hint={hint}
      placeholder={placeholder}
      items={items}
      known={known}
      members={(typed) => tplMembers(scope, typed)}
      snippets={TPL_SNIPPETS}
      error={error}
      className={className}
      footer={
        check && (
          <div className="grid gap-1.5">
            <button type="button" aria-pressed={peek} onClick={() => setPeek(!peek)} className="inline-flex items-center gap-1 justify-self-start text-xs font-medium text-accent hover:underline">
              {peek ? <PencilSimple size={12} /> : <Eye size={12} />}
              {peek ? 'Hide the preview' : 'Preview with the current settings'}
            </button>
            {peek && (
              <pre aria-label="Preview" className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-xl bg-canvas-soft p-2.5 font-mono text-[12px] leading-relaxed text-body">
                {!result ? 'Checking…' : result.failed ? '' : result.text ? previewParts(result.text).map((p, i) => (p.later ? <span key={i} title="Not known yet: filled during the call" className="rounded bg-accent-soft px-0.5 text-accent">{p.text}</span> : p.text)) : '(empty)'}
              </pre>
            )}
          </div>
        )
      }
    />
  );
}
