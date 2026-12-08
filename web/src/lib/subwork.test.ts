import { describe, expect, it } from 'vitest';
import { blockSubKind, foregroundCalls, isInterruptedResult, isMovedToBackground, nestedByParent, parentOf, runningBackgroundWork, subKindOf, subState, subStatusText, subTitle, subworkSummary, SUB_TITLE_MAX } from './subwork';
import type { SubWorkActivity, TranscriptEntry } from './types';

type Use = Extract<TranscriptEntry, { type: 'tool_use' }>;
type Res = Extract<TranscriptEntry, { type: 'tool_result' }>;
let seq = 0;
const use = (id: string, name: string, input: unknown = {}, ts = '2026-01-01T00:00:00Z', parent?: string): Use =>
  ({ seq: ++seq, task_id: 'T', session_id: null, ts, type: 'tool_use', tool_use_id: id, name, input, parent_tool_use_id: parent }) as Use;
const res = (id: string, ok = true, ts = '2026-01-01T00:01:03Z'): Res =>
  ({ seq: ++seq, task_id: 'T', session_id: null, ts, type: 'tool_result', tool_use_id: id, ok, summary: '' }) as Res;
const w = (id: string, status: 'running' | 'done' | 'failed' | 'stopped', ended?: string) => ({
  id, label: id, backgrounded: true, status, started_at: '2026-01-01T00:00:00Z', ended_at: ended ?? null, tool_uses: 2, current_tool: 'Read',
});

describe('classification', () => {
  it('recognises subagents (Agent and legacy Task) and background Bash only', () => {
    expect(subKindOf('Agent', {})).toBe('subagent');
    expect(subKindOf('Task', {})).toBe('subagent');
    expect(subKindOf('Bash', { command: 'sleep 1', run_in_background: true })).toBe('background');
    expect(subKindOf('Bash', { command: 'ls' })).toBeNull();
    expect(subKindOf('Bash', null)).toBeNull();
    expect(subKindOf('Read', {})).toBeNull();
  });
  it('finds nested calls and groups them by parent', () => {
    const n = use('n', 'Read', {}, undefined, 'a');
    expect(parentOf(n)).toBe('a');
    expect(parentOf(use('a', 'Agent'))).toBeNull();
    const m = nestedByParent([use('a', 'Agent'), n, use('m', 'Grep', {}, undefined, 'a')]);
    expect(m.get('a')?.map((x) => x.tool_use_id)).toEqual(['n', 'm']);
  });
});

describe('summary and titles', () => {
  it('summarises only what runs', () => {
    expect(subworkSummary(undefined)).toBeNull();
    const a: SubWorkActivity = { subagents: [w('a', 'running'), w('b', 'running'), w('c', 'done')], background: [w('d', 'running')] };
    expect(subworkSummary(a)).toBe('2 subagents · 1 background');
    expect(subworkSummary({ subagents: [w('a', 'running')], background: [] })).toBe('1 subagent');
    expect(subworkSummary({ subagents: [w('a', 'done')], background: [w('b', 'failed')] })).toBeNull();
  });
  it('titles', () => {
    expect(subTitle('subagent', 'Agent', { description: 'read the file' })).toBe('Subagent: read the file');
    expect(subTitle('background', 'Bash', { command: 'sleep 20', run_in_background: true })).toBe('Running in background: sleep 20');
  });
  it('keeps a long command to one capped line', () => {
    const cmd = `codex exec "$(cat <<'EOF'\nReview the diff.\n\n${'Check every change carefully. '.repeat(20)}\nEOF\n)"`;
    const t = subTitle('background', 'Bash', { command: cmd, run_in_background: true });
    const shown = t.slice('Running in background: '.length);
    expect(shown).not.toMatch(/\n/);
    expect(shown.length).toBe(SUB_TITLE_MAX);
    expect(shown.endsWith('…')).toBe(true);
    expect(shown.startsWith(`codex exec "$(cat <<'EOF' Review the diff. Check`)).toBe(true);
  });
});

describe('subState / subStatusText', () => {
  const t0 = Date.parse('2026-01-01T00:00:42Z');
  it('prefers the daemon activity over the tool result (a background launch ack is not the end)', () => {
    const a: SubWorkActivity = { subagents: [], background: [w('b', 'running')] };
    const s = subState(use('b', 'Bash'), res('b'), a);
    expect(s.status).toBe('running');
    expect(subStatusText(s, t0)).toBe('running 42s');
  });
  it('uses ended_at once finished', () => {
    const a: SubWorkActivity = { subagents: [w('a', 'done', '2026-01-01T00:01:03Z')], background: [] };
    expect(subStatusText(subState(use('a', 'Agent'), res('a'), a))).toBe('done in 1m 03s');
    const f: SubWorkActivity = { subagents: [w('a', 'failed', '2026-01-01T00:00:05Z')], background: [] };
    expect(subStatusText(subState(use('a', 'Agent'), null, f))).toBe('failed after 5s');
    const st: SubWorkActivity = { subagents: [w('a', 'stopped', '2026-01-01T00:00:08Z')], background: [] };
    expect(subStatusText(subState(use('a', 'Agent'), null, st))).toBe('stopped after 8s');
  });
  it('falls back to the tool result, else running', () => {
    expect(subState(use('a', 'Agent'), res('a'), undefined)).toMatchObject({ status: 'done', endedAt: '2026-01-01T00:01:03Z' });
    expect(subState(use('a', 'Agent'), res('a', false), undefined).status).toBe('failed');
    const r = subState(use('a', 'Agent'), null, { subagents: [], background: [] });
    expect(r.status).toBe('running');
    expect(subStatusText(r, t0)).toBe('running 42s');
  });
});

describe('interrupted turns and stopping', () => {
  it('a synthetic interrupted result reads as stopped, not failed', () => {
    const u = use('a', 'Agent');
    const r = { ...res('a', false), summary: 'interrupted' } as Res;
    expect(isInterruptedResult(r)).toBe(true);
    expect(isInterruptedResult({ ok: true, summary: 'interrupted' })).toBe(false);
    expect(isInterruptedResult({ ok: false, summary: 'boom' })).toBe(false);
    expect(subState(u, r, null).status).toBe('stopped');
    expect(subState(u, res('a', false), null).status).toBe('failed');
  });
  it('lists only running backgrounded entries for "Stop background jobs"', () => {
    const a: SubWorkActivity = {
      subagents: [{ ...w('fg', 'running'), backgrounded: false }, w('bgagent', 'running'), w('old', 'done', '2026-01-01T00:02:00Z')],
      background: [w('sleep', 'running'), w('gone', 'stopped', '2026-01-01T00:02:00Z')],
    };
    expect(runningBackgroundWork(a).map((x) => x.id)).toEqual(['bgagent', 'sleep']);
    expect(runningBackgroundWork(null)).toEqual([]);
  });
});

describe('moving foreground work to the background', () => {
  const ack = (id: string, summary: string): Res => ({ ...res(id), summary });
  it('lists running foreground Bash commands and subagents of the main conversation', () => {
    const entries = [
      use('done', 'Bash'), res('done'),
      use('fg', 'Bash', { command: 'make' }),
      use('bg', 'Bash', { command: 'sleep 9', run_in_background: true }),
      use('read', 'Read'),
      use('agent', 'Agent', { description: 'dig' }),
      use('bgagent', 'Agent', { description: 'x', run_in_background: true }),
      use('nested', 'Bash', {}, undefined, 'agent'),
      use('moved', 'Agent', { description: 'moved' }),
    ];
    const a: SubWorkActivity = { subagents: [{ ...w('moved', 'running') }], background: [] };
    expect(foregroundCalls(entries, a)).toEqual(['fg', 'agent']);
    expect(foregroundCalls(entries, null)).toEqual(['fg', 'agent', 'moved']);
  });
  it('a Bash moved to the background is drawn as a background job', () => {
    const fg = use('m', 'Bash', { command: 'make' });
    expect(isMovedToBackground(ack('m', 'Command was manually backgrounded by user with ID: b1. Output is being written to: /t/b1.output.'))).toBe(true);
    expect(isMovedToBackground(ack('m', 'Command did not complete within its 120s timeout and was moved to the background (ID: b1).'))).toBe(true);
    expect(isMovedToBackground(ack('m', 'ok'))).toBe(false);
    expect(blockSubKind(fg, null, null)).toBe(null);
    expect(blockSubKind(fg, ack('m', 'Command was manually backgrounded by user with ID: b1.'), null)).toBe('background');
    expect(blockSubKind(fg, null, { subagents: [], background: [{ ...w('m', 'running') }] })).toBe('background');
    expect(blockSubKind(use('r', 'Read'), ack('r', 'Command was manually backgrounded'), null)).toBe(null);
  });
});
