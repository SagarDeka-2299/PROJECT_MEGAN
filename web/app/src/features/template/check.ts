// A template checked and filled by vesperd's own engine (the `template` tool
// op): its problem, or what it fills to now, with values only a call knows
// marked apart (classic tplCheck).

import { useEffect, useState } from 'react';
import { connection } from '../../lib/connection';

/** What the engine said: the filled text, or the problem (`failed`). */
export interface TplResult {
  text: string;
  failed: boolean;
}

let next = 1;

/** Run a tool op (`template`, …) and wait for its answer, which comes as an `agent` frame. */
export function toolOp(action: string, args: Record<string, unknown>, timeoutMs = 15_000): Promise<TplResult> {
  return new Promise((resolve, reject) => {
    const id = `tpl-${Date.now()}-${next++}`;
    const timer = setTimeout(() => {
      off();
      reject(new Error('No answer'));
    }, timeoutMs);
    const off = connection.onFrame('agent', (f) => {
      const a = f.agent;
      if (!a?.tool_op || a.id !== id) return;
      clearTimeout(timer);
      off();
      resolve({ text: String(a.text ?? ''), failed: !!a.failed });
    });
    if (!connection.send({ op: 'tool_op', id, action, args })) {
      clearTimeout(timer);
      off();
      reject(new Error('Not connected'));
    }
  });
}

/** Parts of a preview: plain text, and values a call fills in (between U+E000 and U+E001). */
export function previewParts(text: string): { text: string; later?: boolean }[] {
  return text.split(/([^]*)/).map((t, i) => (i % 2 ? { text: t, later: true } : { text: t }));
}

/** `text` checked a moment after it stops changing (`on` false: not checked). */
export function useTemplateCheck(text: string, variables: unknown[], on = true): TplResult | null {
  const [result, setResult] = useState<TplResult | null>(null);
  const vars = JSON.stringify(variables);
  useEffect(() => {
    if (!on || connection.state.status !== 'connected') return;
    let live = true;
    const t = setTimeout(() => {
      toolOp('template', { text, variables: JSON.parse(vars) })
        .then((r) => live && setResult(r))
        .catch(() => {});
    }, 350);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [text, vars, on]);
  return on ? result : null;
}
