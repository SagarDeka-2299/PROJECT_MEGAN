// A code tool's TypeScript, the guided way: the imports and run()'s body are
// yours; the arguments' interface and the function head come from the tool's
// arguments and description (vesperd writes them: `code_layout`). Plain,
// auto-growing monospace boxes (classic GuidedCode, CodeSeg).

import { BracketsCurly, LockSimple } from '@phosphor-icons/react';
import { useEffect, useId, useState } from 'react';
import { cn } from '../../../../components/ui';
import { toolOp } from './store';

const lineCount = (s: string) => (s ? s.split('\n').length : 0);

/**
 * Where each part starts in the file vesperd runs (runner::source): the
 * imports and a blank line, the layout, the body, then `return result;`.
 */
export function codeLines(imports: string, layout: string, body: string) {
  const im = imports.trimEnd();
  const layoutStart = im.trim() ? lineCount(im) + 2 : 1;
  const bodyStart = layoutStart + (layout.match(/\n/g)?.length ?? 0);
  return { layoutStart, bodyStart, returnStart: bodyStart + lineCount(body.trimEnd()) };
}

/** One part of the file: a monospace box that grows with its lines (read only, or yours). */
export function CodeBox({ label, value, onChange, start, minRows = 2, placeholder, error }: { label: string; value: string; onChange?: (v: string) => void; start?: number; minRows?: number; placeholder?: string; error?: string }) {
  const id = useId();
  const readOnly = !onChange;
  const rows = Math.max(minRows, lineCount(value || ''));
  return (
    <div className="grid gap-1">
      <label htmlFor={id} className="flex items-center gap-1.5 text-xs font-medium text-muted">
        {readOnly ? <LockSimple size={12} aria-hidden /> : <BracketsCurly size={12} aria-hidden />}
        <span className="min-w-0 flex-1 truncate">{label}</span>
        {start != null && <span className="shrink-0 font-mono text-[11px] text-muted-soft">line {start}</span>}
      </label>
      <textarea
        id={id}
        rows={rows}
        wrap="off"
        spellCheck={false}
        autoCapitalize="off"
        autoCorrect="off"
        readOnly={readOnly}
        value={value}
        placeholder={placeholder}
        aria-invalid={error ? true : undefined}
        onChange={(e) => onChange?.(e.target.value)}
        className={cn(
          'w-full resize-none overflow-x-auto overflow-y-hidden whitespace-pre rounded-xl border px-3 py-2 font-mono text-[12.5px] leading-[19px] text-ink focus:outline-none',
          readOnly ? 'border-dashed border-hairline bg-canvas-soft text-muted' : 'border-hairline bg-surface hover:border-hairline-strong focus:border-accent',
          error && 'border-error',
        )}
      />
      {error && (
        <p className="text-xs text-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** The layout vesperd writes for `t` (refreshed as its name, description and arguments change). */
function useLayout(t: any) {
  const [layout, setLayout] = useState('// …\n');
  const { name, description, parameters } = t;
  useEffect(() => {
    let gone = false;
    const timer = setTimeout(async () => {
      const r = await toolOp('code_layout', { tool: { kind: 'code', name, description, parameters } }, true);
      if (!gone && r) setLayout(r.failed ? `// ${r.text}\n` : r.text);
    }, 250);
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [name, description, parameters]);
  return layout;
}

/** A code tool's file: imports, the layout (read only), run()'s body, the return (read only). */
export function GuidedCode({ t, onChange, error }: { t: any; onChange: (field: 'imports' | 'body', v: string) => void; error?: string }) {
  const layout = useLayout(t);
  const at = codeLines(t.imports || '', layout, t.body || '');
  return (
    <div className="grid gap-2">
      <CodeBox label="Packages and imports (yours)" value={t.imports || ''} onChange={(v) => onChange('imports', v)} start={1} placeholder={'import { format } from "jsr:@std/fmt/duration";'} />
      <CodeBox label="From the arguments and description above" value={layout.trimEnd()} start={at.layoutStart} minRows={1} />
      <CodeBox label="Inside run(): read args, set result (yours)" value={t.body || ''} onChange={(v) => onChange('body', v)} start={at.bodyStart} minRows={3} error={error} />
      <CodeBox label="What goes back" value={'  return result;\n}'} start={at.returnStart} minRows={1} />
    </div>
  );
}
