// A tool's test cases: written by the tool-making agent from its description
// and arguments (or by hand), each run for real (classic ToolTests).

import { CheckCircle, ListChecks, Play, Plus, Sparkle, Trash, WarningCircle } from '@phosphor-icons/react';
import { Badge, Button, EmptyState, IconButton, Input, Spinner } from '../../../../components/ui';
import { paramExample, type Param } from './model';
import { ArgInputs } from './ParamRows';
import { tools, useTools, type TestCase } from './store';

const NO_CASES: TestCase[] = [];

function CaseStatus({ c }: { c: TestCase }) {
  if (c.busy) return <Badge tone="info" icon={<Spinner size={12} />}>Running…</Badge>;
  if (c.status === 'passed') return <Badge tone="success" icon={<CheckCircle size={12} />}>Passed</Badge>;
  if (c.status === 'failed') return <Badge tone="error" icon={<WarningCircle size={12} />}>Failed</Badge>;
  return <Badge>Not run</Badge>;
}

/** The test cases of tool `t` (`server`: its MCP server, for an MCP tool). */
export function ToolTests({ t, params, server }: { t: any; params: Param[]; server?: any }) {
  const cases = useTools((s) => s.tests[t.name] ?? NO_CASES);
  const writing = useTools((s) => !!s.writing[t.name]);
  const edit = (fn: (cs: TestCase[]) => void, save: 'now' | 'later' = 'now') => tools.editCases(t.name, fn, save);
  return (
    <div className="grid gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <p className="min-w-0 flex-1 basis-48 text-xs text-muted">Each case calls the tool for real with these arguments.</p>
        <Button size="sm" icon={<Sparkle size={14} />} loading={writing} onClick={() => tools.write(t)}>
          {writing ? 'Writing…' : 'Write test cases'}
        </Button>
        {cases.length > 0 && (
          <Button size="sm" icon={<Play size={14} />} onClick={() => cases.forEach((_, i) => tools.run(t, i, server))}>
            Run all
          </Button>
        )}
        <Button size="sm" icon={<Plus size={14} />} onClick={() => edit((cs) => cs.push({ why: '', args: Object.fromEntries(params.filter((p) => p.required).map((p) => [p.name, paramExample(p)])), output: '', status: '' }))}>
          Add a test case
        </Button>
      </div>
      {!cases.length &&
        (writing ? (
          <EmptyState icon={<Spinner size={24} />} title="Writing test cases…">
            From its description and arguments, then running them.
          </EmptyState>
        ) : (
          <EmptyState icon={<ListChecks size={28} />} title="No test cases yet">
            Write some from its description, or add your own.
          </EmptyState>
        ))}
      {cases.map((c, j) => (
        <section key={j} aria-label={`Case ${j + 1}`} className="grid gap-3 rounded-xl border border-hairline p-3">
          <div className="flex flex-wrap items-center gap-2">
            <b className="text-[13px] font-medium text-ink">Case {j + 1}</b>
            <Input aria-label="What it checks" placeholder="What it checks" className="h-8 min-w-0 flex-1 basis-40 text-[13px]" value={c.why || ''} onChange={(e) => edit((cs) => (cs[j].why = e.target.value), 'later')} />
            <CaseStatus c={c} />
            <Button size="sm" icon={<Play size={14} />} disabled={c.busy} onClick={() => tools.run(t, j, server)}>
              Run
            </Button>
            <IconButton size="sm" label={`Delete case ${j + 1}`} icon={<Trash size={14} />} onClick={() => edit((cs) => cs.splice(j, 1))} />
          </div>
          <div className="grid gap-3 md:grid-cols-2">
            <div className="grid content-start gap-1.5">
              <span className="text-xs font-medium uppercase tracking-wide text-muted">Input</span>
              <ArgInputs params={params} args={c.args || {}} onChange={(a) => edit((cs) => (cs[j].args = a), 'later')} />
            </div>
            <div className="grid content-start gap-1.5">
              <span className="text-xs font-medium uppercase tracking-wide text-muted">Output</span>
              {c.output ? <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-xl bg-canvas-soft p-2.5 font-mono text-[12px] leading-relaxed text-ink-2">{c.output}</pre> : <p className="text-xs text-muted">Run it to see what it answers.</p>}
            </div>
          </div>
        </section>
      ))}
    </div>
  );
}
