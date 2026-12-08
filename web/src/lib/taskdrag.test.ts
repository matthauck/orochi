import { describe, expect, it } from 'vitest';
import { canDropTask } from './taskdrag';
import type { TaskView } from './types';

const t = (id: string, parent: string | null = null) => ({ id, title: id, parent_id: parent }) as unknown as TaskView;
// top > mid > leaf; other at the top level.
const tasks = { top: t('top'), mid: t('mid', 'top'), leaf: t('leaf', 'mid'), other: t('other') };

describe('canDropTask', () => {
  it('groups a task under an unrelated one', () => {
    expect(canDropTask(tasks, 'other', 'leaf')).toBe(true);
    expect(canDropTask(tasks, 'leaf', 'other')).toBe(true);
    expect(canDropTask(tasks, 'leaf', 'top')).toBe(true);
  });
  it('refuses itself, its own descendants and its current parent', () => {
    expect(canDropTask(tasks, 'top', 'top')).toBe(false);
    expect(canDropTask(tasks, 'top', 'leaf')).toBe(false);
    expect(canDropTask(tasks, 'mid', 'leaf')).toBe(false);
    expect(canDropTask(tasks, 'leaf', 'mid')).toBe(false);
    expect(canDropTask(tasks, 'nope', 'top')).toBe(false);
    expect(canDropTask(tasks, 'top', 'nope')).toBe(false);
  });
  it('moves only a grouped task to the top level', () => {
    expect(canDropTask(tasks, 'mid', null)).toBe(true);
    expect(canDropTask(tasks, 'other', null)).toBe(false);
  });
  it('survives a parent cycle in stale data', () => {
    const loop = { a: t('a', 'b'), b: t('b', 'a'), c: t('c') };
    expect(canDropTask(loop, 'c', 'a')).toBe(true);
  });
});
