import { describe, expect, it } from 'vitest';
import { todosOf } from './todos';
import type { TranscriptEntry } from './types';

let seq = 0;
const base = () => ({ seq: ++seq, task_id: 'T', session_id: 's', ts: '2026-01-01T00:00:00Z' });
const use = (id: string, name: string, input: unknown, parent?: string): TranscriptEntry =>
  ({ ...base(), type: 'tool_use', tool_use_id: id, name, input, ...(parent ? { parent_tool_use_id: parent } : {}) }) as TranscriptEntry;
const res = (id: string, summary: string, ok = true, parent?: string): TranscriptEntry =>
  ({ ...base(), type: 'tool_result', tool_use_id: id, ok, summary, ...(parent ? { parent_tool_use_id: parent } : {}) }) as TranscriptEntry;

describe('todosOf', () => {
  it('is null without task-list calls', () => {
    expect(todosOf([])).toBeNull();
    expect(todosOf([use('a', 'Read', { file_path: 'x' })])).toBeNull();
  });

  it('clears the list once everything is completed, or when it is emptied', () => {
    const open = use('a', 'TodoWrite', { todos: [{ content: 'A', status: 'in_progress' }] });
    expect(todosOf([open])).not.toBeNull();
    expect(todosOf([open, use('b', 'TodoWrite', { todos: [{ content: 'A', status: 'completed' }] })])).toBeNull();
    expect(todosOf([open, use('c', 'mcp__orochi__todo_write', { todos: [] })])).toBeNull();
  });

  it('takes the latest TodoWrite snapshot', () => {
    const l = todosOf([
      use('a', 'TodoWrite', { todos: [{ content: 'Read code', status: 'in_progress', activeForm: 'Reading code' }] }),
      res('a', 'ok'),
      use('b', 'TodoWrite', {
        todos: [
          { content: 'Read code', status: 'completed', activeForm: 'Reading code' },
          { content: 'Fix bug', status: 'in_progress', activeForm: 'Fixing bug' },
          { content: 'Run tests', status: 'bogus' },
          { content: '  ', status: 'pending' },
        ],
      }),
    ])!;
    expect(l.items.map((t) => [t.title, t.status, t.active])).toEqual([
      ['Read code', 'completed', 'Reading code'],
      ['Fix bug', 'in_progress', 'Fixing bug'],
      ['Run tests', 'pending', undefined],
    ]);
    expect(l.done).toBe(1);
  });

  it('follows TaskCreate / TaskUpdate by the ids in the results', () => {
    const l = todosOf([
      use('c1', 'TaskCreate', { subject: 'Write parser', description: 'd', activeForm: 'Writing parser' }),
      res('c1', 'Task #1 created successfully: Write parser'),
      use('c2', 'TaskCreate', { subject: 'Add tests', description: 'd' }),
      res('c2', 'Task #2 created successfully: Add tests'),
      use('c3', 'TaskCreate', { subject: 'Scratch', description: 'd' }),
      res('c3', 'Task #3 created successfully: Scratch'),
      use('u1', 'TaskUpdate', { taskId: '1', status: 'completed' }),
      use('u2', 'TaskUpdate', { taskId: '2', status: 'in_progress', subject: 'Add more tests' }),
      use('u3', 'TaskUpdate', { taskId: '3', status: 'deleted' }),
      use('u9', 'TaskUpdate', { taskId: '9', status: 'completed' }),
      use('c4', 'TaskCreate', { subject: 'Pending result', description: 'd' }),
    ])!;
    expect(l.items.map((t) => [t.title, t.status])).toEqual([
      ['Write parser', 'completed'],
      ['Add more tests', 'in_progress'],
      ['Pending result', 'pending'],
    ]);
  });

  it("reads orochi's todo_write like TodoWrite", () => {
    const l = todosOf([
      use('a', 'mcp__orochi__todo_write', { todos: [{ content: 'Fix', activeForm: 'Fixing', status: 'in_progress' }, { content: 'Test', status: 'pending' }] }),
    ])!;
    expect(l.items.map((t) => [t.title, t.active, t.status])).toEqual([['Fix', 'Fixing', 'in_progress'], ['Test', undefined, 'pending']]);
  });

  it('ignores failed calls and subagent calls; the last tool family wins', () => {
    const l = todosOf([
      use('c1', 'TaskCreate', { subject: 'Old', description: 'd' }),
      res('c1', 'Task #1 created successfully: Old'),
      use('a', 'TodoWrite', { todos: [{ content: 'New', status: 'pending' }] }),
      use('b', 'TodoWrite', { todos: [{ content: 'Bad', status: 'pending' }] }),
      res('b', 'error', false),
      use('s', 'TodoWrite', { todos: [{ content: 'Sub', status: 'pending' }] }, 'agent1'),
    ])!;
    expect(l.items.map((t) => t.title)).toEqual(['New']);
  });
});
