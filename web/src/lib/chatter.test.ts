import { describe, expect, it } from 'vitest';
import { chatterKind, chatterRuns, firstLine, fitsOneLine, runNames, runSummary, stoppedLabel, stoppedSubtasks } from './chatter';
import { buildBlocks, type Block } from './transcriptblocks';
import type { TranscriptEntry } from './types';

let seq = 0;
const base = () => ({ seq: ++seq, task_id: 'T1', session_id: 'S', ts: '2026-12-14T00:00:00Z' });
const user = (text: string, extra: Record<string, unknown> = {}): TranscriptEntry =>
  ({ ...base(), type: 'user_message', text, queued: false, withdrawn: false, steered: false, ...extra }) as TranscriptEntry;
const from = (title: string) => user(`[from task "${title}" (X), …]\n\nhi`, { from_task: { task_id: 'X' + title, title } });
const stopped = (title: string) => user(`[orochi: subtask "${title}" (task 01AB) stopped: done (merged). A hint only, no need to answer; list_tasks or message_task if you need more.]`, { notice: 'subtask_stopped' });
const send = (to: string): TranscriptEntry[] => {
  const id = `u${seq}`;
  return [
    { ...base(), type: 'tool_use', tool_use_id: id, name: 'mcp__orochi__message_task', input: { task_id: to, message: 'x' }, parent_tool_use_id: null },
    { ...base(), type: 'tool_result', tool_use_id: id, ok: true, summary: 'Delivered', parent_tool_use_id: null },
  ];
};
const text = (t: string): TranscriptEntry => ({ ...base(), type: 'assistant_text', message_id: `m${seq}`, text: t, partial: false });

const names = (b: Block): string[] => (b.kind === 'entry' && b.e.type === 'user_message' && b.e.from_task ? [b.e.from_task.title] : b.kind === 'entry' && b.e.type === 'user_message' ? stoppedSubtasks(b.e.text).map((s) => s.title) : ['out']);

describe('chatter', () => {
  it('knows which blocks are chatter', () => {
    const bs = buildBlocks([from('a'), stopped('b'), ...send('c'), user('plain'), user('restart', { notice: 'restarted' }), user('gone', { from_task: { task_id: 'X', title: 'x' }, withdrawn: true })]);
    expect(bs.map(chatterKind)).toEqual(['in', 'stopped', 'out', null, null, null]);
  });

  it('folds runs of two or more, broken by anything else', () => {
    const bs = buildBlocks([from('a'), text('reply'), from('a'), stopped('b'), from('a'), ...send('c'), text('ok'), stopped('d')]);
    const runs = chatterRuns(bs, (b) => names(b));
    expect([...runs.values()]).toEqual([{ start: 2, end: 5, in: 2, out: 1, stopped: 1, names: ['a', 'b', 'out'] }]);
    expect(runSummary(runs.get(2)!)).toBe('3 messages between agents · 1 subtask stopped');
  });

  it('does not join blocks the caller keeps apart', () => {
    const bs = buildBlocks([from('a'), from('b'), from('c')]);
    expect([...chatterRuns(bs, () => [], (i) => i !== 1).keys()]).toEqual([0]);
  });

  it('summarizes', () => {
    expect(runSummary({ start: 0, end: 1, in: 2, out: 0, stopped: 0, names: [] })).toBe('2 messages from agents');
    expect(runSummary({ start: 0, end: 1, in: 0, out: 1, stopped: 3, names: [] })).toBe('1 message to agents · 3 subtasks stopped');
    expect(runNames(['a', 'b'])).toBe('a, b');
    expect(runNames(['a', 'b', 'c', 'd', 'e'])).toBe('a, b, c and 2 more');
  });

  it('reads the subtasks a notice names', () => {
    const one = '[orochi: subtask "say \\"hi\\"" (task 01ABC) stopped: needs your input (which DB?). A hint only…]';
    expect(stoppedSubtasks(one)).toEqual([{ title: 'say "hi"', task_id: '01ABC', status: 'needs your input' }]);
    const two = '[orochi: subtask "a" (task 01A) stopped: done. A hint…]\n[orochi: subtask "b" (task 01B) stopped: waiting on CI. A hint…]';
    expect(stoppedSubtasks(two).map((s) => `${s.title}:${s.status}`)).toEqual(['a:done', 'b:waiting on CI']);
    expect(stoppedLabel(one, 'generic')).toBe('Subtask stopped · “say "hi"”: needs your input');
    expect(stoppedLabel(two, 'generic')).toBe('2 subtasks stopped · “a”: done, “b”: waiting on CI');
    expect(stoppedLabel('something else', 'generic')).toBe('generic');
  });

  it('previews a message in one line', () => {
    expect(firstLine('\n## Done\n\nmore')).toBe('Done');
    expect(firstLine('- **the API** is `ready`')).toBe('the API is ready');
    expect(fitsOneLine('short note')).toBe(true);
    expect(fitsOneLine('two\nlines')).toBe(false);
    expect(fitsOneLine('x'.repeat(141))).toBe(false);
  });
});
