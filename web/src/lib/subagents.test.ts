import { describe, expect, it } from 'vitest';
import { defaultSubagent, subagentRows, subagentTimeline } from './subagents';
import { buildBlocks } from './transcriptblocks';
import type { TranscriptEntry } from './types';

let seq = 0;
const base = () => ({ seq: ++seq, task_id: 'T', session_id: null, ts: '2026-01-01T00:00:00Z' });
const use = (id: string, name: string, input: unknown = {}, parent?: string) =>
  ({ ...base(), type: 'tool_use', tool_use_id: id, name, input, parent_tool_use_id: parent }) as TranscriptEntry;
const res = (id: string, summary = '', parent?: string, ok = true) =>
  ({ ...base(), type: 'tool_result', tool_use_id: id, ok, summary, parent_tool_use_id: parent }) as TranscriptEntry;
const said = (parent: string, text: string, thinking = false) =>
  ({ ...base(), type: 'subagent_text', parent_tool_use_id: parent, text, thinking }) as TranscriptEntry;
const reply = (text: string) => ({ ...base(), type: 'assistant_text', message_id: 'm', text, partial: false }) as TranscriptEntry;

const entries: TranscriptEntry[] = [
  use('a', 'Agent', { description: 'find it', subagent_type: 'Explore' }),
  said('a', 'where could it be', true),
  use('r1', 'Read', { file_path: 'x.rs' }, 'a'),
  res('r1', '10 lines', 'a'),
  use('b', 'Agent', { description: 'dig deeper' }, 'a'),
  said('b', 'deeper'),
  reply('Started them.'),
  use('bg', 'Bash', { command: 'sleep 9', run_in_background: true }),
  use('c', 'Task', { description: 'second' }),
  said('a', 'It is in x.rs.'),
  res('a', 'It is in x.rs.'),
];

describe('subagentRows', () => {
  it('lists subagent calls as a tree in start order, not background shell jobs', () => {
    expect(subagentRows(entries).map((r) => [r.use.tool_use_id, r.depth])).toEqual([['a', 0], ['b', 1], ['c', 0]]);
  });
  it('lists a nested one whose parent call is not loaded at the top', () => {
    const rows = subagentRows([use('b', 'Agent', {}, 'gone'), use('b2', 'Agent', {}, 'b')]);
    expect(rows.map((r) => [r.use.tool_use_id, r.depth])).toEqual([['b', 0], ['b2', 1]]);
  });
});

describe('subagentTimeline', () => {
  it("is the subagent's own text, thinking and calls in order, with results", () => {
    const t = subagentTimeline(entries, 'a');
    expect(t.map((i) => (i.kind === 'text' ? `${i.thinking ? 'think' : 'say'}:${i.text}` : `tool:${i.use.tool_use_id}:${i.result?.summary ?? '-'}`))).toEqual([
      'think:where could it be',
      'tool:r1:10 lines',
      'tool:b:-',
      'say:It is in x.rs.',
    ]);
  });
});

describe('main transcript', () => {
  it('leaves subagent text out of the top-level blocks', () => {
    const kinds = buildBlocks(entries).map((b) => (b.kind === 'tool' ? `tool:${b.use.tool_use_id}` : b.e.type));
    expect(kinds).toEqual(['tool:a', 'assistant_text', 'tool:bg', 'tool:c']);
  });
});

describe('defaultSubagent', () => {
  const rows = subagentRows(entries);
  it('picks the latest running one', () => {
    expect(defaultSubagent(rows, (id) => id === 'a' || id === 'b')).toBe('b');
  });
  it('else the latest', () => {
    expect(defaultSubagent(rows, () => false)).toBe('c');
    expect(defaultSubagent([], () => false)).toBeNull();
  });
});
