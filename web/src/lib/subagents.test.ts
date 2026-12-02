import { describe, expect, it } from 'vitest';
import { subagentEntries, subagentTitle, subagentTree } from './subagents';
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

const show = (es: TranscriptEntry[]) =>
  es.map((e) => {
    switch (e.type) {
      case 'user_message': return `ask:${e.text}`;
      case 'assistant_text': return `say:${e.text}`;
      case 'thinking': return `think:${e.text}`;
      case 'tool_use': return `use:${e.tool_use_id}${e.parent_tool_use_id ? `<${e.parent_tool_use_id}` : ''}`;
      case 'tool_result': return `res:${e.tool_use_id}${e.parent_tool_use_id ? `<${e.parent_tool_use_id}` : ''}`;
      default: return e.type;
    }
  });

describe('subagentEntries', () => {
  const withPrompt = entries.map((e) => (e.type === 'tool_use' && e.tool_use_id === 'a' ? { ...e, input: { ...(e.input as object), prompt: 'Find where it is.' } } : e));
  it('is the prompt, then its own text, thinking and calls at the top, its subagents nested', () => {
    expect(show(subagentEntries(withPrompt, 'a'))).toEqual([
      'ask:Find where it is.',
      'think:where could it be',
      'use:r1',
      'res:r1',
      'use:b',
      'subagent_text', // b's own text: stays tagged, nested under b's call
      'say:It is in x.rs.',
    ]);
  });
  it('shows as blocks of its own, nothing from the main agent or other subagents', () => {
    const kinds = buildBlocks(subagentEntries(withPrompt, 'a')).map((b) => (b.kind === 'tool' ? `tool:${b.use.tool_use_id}` : b.e.type));
    expect(kinds).toEqual(['user_message', 'thinking', 'tool:r1', 'tool:b', 'assistant_text']);
  });
  it("closes with the call's result when the subagent recorded no text", () => {
    const es = [use('x', 'Agent', { prompt: 'p' }), use('r', 'Read', {}, 'x'), res('r', '', 'x'), res('x', 'The report.')];
    expect(show(subagentEntries(es, 'x'))).toEqual(['ask:p', 'use:r', 'res:r', 'say:The report.']);
  });
  it('is empty for an id that is not a subagent call', () => {
    expect(subagentEntries(entries, 'r1')).toEqual([]);
    expect(subagentEntries(entries, 'nope')).toEqual([]);
  });
});

describe('subagentTree', () => {
  const w = (id: string, started: string, status: 'running' | 'done' = 'running') =>
    ({ id, label: id, backgrounded: false, status, started_at: started, tool_uses: 0 }) as const;
  const act = { subagents: [w('c', '2026-01-01T00:00:03Z', 'done'), w('b', '2026-01-01T00:00:02Z'), w('a', '2026-01-01T00:00:01Z')], background: [] };
  it('is flat in start order without the transcript', () => {
    expect(subagentTree(act).map((r) => [r.w.id, r.depth])).toEqual([['a', 0], ['b', 0], ['c', 0]]);
  });
  it('nests by the transcript once loaded', () => {
    expect(subagentTree(act, entries).map((r) => [r.w.id, r.depth])).toEqual([['a', 0], ['b', 1], ['c', 0]]);
  });
  it('is empty without activity', () => {
    expect(subagentTree(null)).toEqual([]);
  });
});

describe('subagentTitle', () => {
  it('prefers the description, then the type', () => {
    expect(subagentTitle({ name: 'Agent', input: { description: ' find ', subagent_type: 'Explore' } })).toBe('find');
    expect(subagentTitle({ name: 'Agent', input: { subagent_type: 'Explore' } })).toBe('Explore');
    expect(subagentTitle({ name: 'Task', input: null })).toBe('Task');
  });
});

describe('main transcript', () => {
  it('leaves subagent text out of the top-level blocks', () => {
    const kinds = buildBlocks(entries).map((b) => (b.kind === 'tool' ? `tool:${b.use.tool_use_id}` : b.e.type));
    expect(kinds).toEqual(['tool:a', 'assistant_text', 'tool:bg', 'tool:c']);
  });
});
