import { describe, expect, it } from 'vitest';
import { activePrTask, canAddressPr, prSessionBadge, prTaskLabel, startingLabel, tasksForPr, withTask } from './prtasks';
import type { PrView, TaskView } from './types';

const t = (id: string, x: Partial<TaskView>) =>
  ({ id, kind: 'review', created_at: '2026-11-01T00:00:00Z', done_at: null, archived_at: null, pending_permissions: 0, agent_state: 'idle', status: 'idle', activity: null, ...x }) as unknown as TaskView;
const pr = (ids: string[]) => ({ task_ids: ids }) as unknown as PrView;

describe('tasksForPr', () => {
  const tasks = {
    a: t('a', { done_at: '2026-11-02T00:00:00Z', created_at: '2026-11-03T00:00:00Z' }),
    b: t('b', { created_at: '2026-11-01T00:00:00Z' }),
    c: t('c', { kind: 'work', created_at: '2026-11-04T00:00:00Z' }),
    d: t('d', { archived_at: '2026-11-05T00:00:00Z' }),
  };
  it('puts unfinished first, newest first, and skips archived / unknown ids', () => {
    expect(tasksForPr(pr(['a', 'b', 'c', 'd', 'zz']), tasks).map((x) => x.id)).toEqual(['c', 'b', 'a']);
    expect(tasksForPr(null, tasks)).toEqual([]);
  });
  it('finds the unfinished session of a kind to reopen', () => {
    expect(activePrTask(pr(['a', 'b', 'c']), tasks, 'review')?.id).toBe('b');
    expect(activePrTask(pr(['a']), tasks, 'review')).toBeNull();
    expect(activePrTask(pr(['a', 'b', 'c']), tasks, 'work')?.id).toBe('c');
  });
  it('badges a PR row with its live session', () => {
    const b = prSessionBadge(pr(['b']), { b: t('b', { agent_state: 'running', status: 'running' }) })!;
    expect(b.text).toBe('review');
    expect(b.title).toBe('review · running');
    expect(b.live).toBe(true);
    expect(b.taskId).toBe('b');
    expect(prSessionBadge(pr(['a']), tasks)).toBeNull();
  });
});

describe('start labels', () => {
  const open = t('x', {});
  it('flips from start to open as soon as the task exists, and shows Starting… in flight', () => {
    expect(prTaskLabel('review', null, false)).toBe('Start review');
    expect(prTaskLabel('review', null, true)).toBe('Starting…');
    expect(prTaskLabel('review', open, false)).toBe('Open review');
    expect(prTaskLabel('work', null, false)).toBe('Work on it');
    expect(prTaskLabel('work', open, false)).toBe('Open work session');
    expect(prTaskLabel('review', null, false, true)).toBe('Self-review');
  });
  it('adds the task id once', () => {
    const p = pr(['a']);
    expect(withTask(p, 'b').task_ids).toEqual(['a', 'b']);
    expect(withTask(withTask(p, 'b'), 'b').task_ids).toEqual(['a', 'b']);
  });
  it('words the start phase', () => {
    expect(startingLabel('worktree')).toBe('Preparing worktree…');
    expect(startingLabel('agent')).toBe('Starting agent…');
    expect(startingLabel('clone')).toBe('Waiting for clone…');
    expect(startingLabel(undefined)).toBeNull();
  });
});

describe('canAddressPr', () => {
  const tasks = { w: t('w', { kind: 'work' }), x: t('x', { kind: 'work', done_at: '2026-11-02T00:00:00Z' }) };
  const p = (role: string, ids: string[]) => ({ my_role: role, task_ids: ids }) as unknown as PrView;
  it('is for my own PRs, or ones with an unfinished work session', () => {
    expect(canAddressPr(p('author', []), tasks)).toBe(true);
    expect(canAddressPr(p('reviewer', []), tasks)).toBe(false);
    expect(canAddressPr(p('reviewer', ['w']), tasks)).toBe(true);
    expect(canAddressPr(p('reviewer', ['x']), tasks)).toBe(false);
    expect(canAddressPr(null, tasks)).toBe(false);
  });
});
