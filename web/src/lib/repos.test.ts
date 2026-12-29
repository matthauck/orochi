import { describe, expect, it } from 'vitest';
import { openPrCounts, openTaskCounts, removeWithTasks, repoRows, slotText } from './repos';
import type { PrView, Repo, Slot, TaskView } from './types';

const repo = (id: string, full_name: string | null, name = 'x', remote_url = 'git@github.com:o/x.git') => ({ id, name, full_name, remote_url }) as Repo;
const task = (repo_id: string, over: Partial<TaskView> = {}) => ({ repo_id, done_at: null, archived_at: null, ...over }) as TaskView;
const pr = (owner: string, r: string, state = 'open') => ({ owner, repo: r, state }) as PrView;

describe('repo rows', () => {
  it('counts open tasks and open PRs per repo, sorted by name', () => {
    const rows = repoRows(
      [repo('B', 'o/beta'), repo('A', 'O/Alpha', 'alpha', 'https://ghe.example/o/alpha.git')],
      [task('A'), task('A', { done_at: 'x' }), task('A', { archived_at: 'y' }), task('B')],
      [pr('o', 'alpha'), pr('o', 'alpha', 'merged'), pr('o', 'Alpha'), pr('o', 'beta')],
    );
    expect(rows.map((r) => [r.label, r.host, r.openTasks, r.openPrs])).toEqual([
      ['O/Alpha', 'ghe.example', 1, 2], ['o/beta', 'github.com', 1, 1],
    ]);
  });
  it('falls back to the short name without a full name', () => {
    expect(repoRows([repo('A', null, 'solo')], [], [])[0]).toMatchObject({ label: 'solo', openTasks: 0, openPrs: 0 });
  });
  it('counters ignore unrelated rows', () => {
    expect(openTaskCounts([task('A', { done_at: 'x' })]).size).toBe(0);
    expect(openPrCounts([pr('o', 'r', 'closed')]).size).toBe(0);
  });
});

describe('slotText', () => {
  const s = (state: Slot['state']) => ({ state }) as Slot;
  it('summarises leased / total, and dirty slots', () => {
    expect(slotText(undefined)).toBeNull();
    expect(slotText([s('free'), s('leased'), s('dirty')])).toBe('1 / 3 leased, 1 dirty');
    expect(slotText([])).toBe('0 / 0 leased');
  });
});

describe('removing a repo with archived tasks', () => {
  const why = 'the repo has 3 archived tasks; removing it deletes them (pass force)';
  it('names the repo and keeps the files choice', () => {
    const del = removeWithTasks('o/x', '/src/x', why, true);
    expect(del.text).toBe('Removing o/x deletes its 3 archived tasks and its files in /src/x.');
    expect(del.button).toBe('Delete tasks and files');
    const keep = removeWithTasks('o/x', '/src/x', why.replace('3 archived tasks', '1 archived task'), false);
    expect(keep.text).toBe('Removing o/x deletes its 1 archived task. Its files stay in /src/x.');
    expect(keep.button).toBe('Delete tasks, keep files');
  });
});
