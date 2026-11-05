import { describe, expect, it } from 'vitest';
import { buildSections } from './lists';
import type { TaskView } from './types';

const task = (id: string, done: boolean) =>
  ({ id, title: id, repo_id: 'R', turn: 'nobody', updated_at: id, done_at: done ? 'x' : null }) as unknown as TaskView;
const tasks = { a: task('a', false), b: task('b', true) };

describe('buildSections showDone', () => {
  it('hides done tasks by default', () => {
    const s = buildSections('tasks', tasks, [], []);
    expect(s[0].items.map((i) => i.taskId)).toEqual(['a']);
  });
  it('lists done tasks when showDone is set', () => {
    const s = buildSections('tasks', tasks, [], [], '', true);
    expect(s[0].items.map((i) => i.taskId).sort()).toEqual(['a', 'b']);
  });
});
