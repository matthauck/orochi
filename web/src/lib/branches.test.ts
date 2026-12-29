import { describe, expect, it } from 'vitest';
import { relatedRows, taskPrRef } from './branches';
import type { TaskBranch } from './types';

const b = (branch: string, current: boolean, pr: Partial<NonNullable<TaskBranch['pr']>> | null, pr_number: number | null = pr?.number ?? null): TaskBranch => ({
  branch, current, pr_number, first_seen: '', last_seen: '',
  pr: pr ? { forge: 'github', owner: 'o', repo: 'r', number: 1, title: 't', state: 'open', draft: false, html_url: 'https://x/1', ...pr } : null,
});

describe('related branches', () => {
  it('hides a lone current branch', () => {
    expect(relatedRows([])).toEqual([]);
    expect(relatedRows([b('a', true, { number: 4 })])).toEqual([]);
  });
  it('names the repo of a PR that is not in the task\'s own', () => {
    expect(taskPrRef({ pr_number: null })).toBeNull();
    expect(taskPrRef({ pr_number: 7 })).toBe('#7');
    expect(taskPrRef({ pr_number: 7, pr_repo: 'up/r' })).toBe('up/r#7');
  });
  it('lists every branch with its PR', () => {
    const rows = relatedRows([b('c', true, null), b('b', false, { number: 56, draft: true }), b('a', false, null, 55)]);
    expect(rows.map((r) => [r.branch, r.current, r.prLabel, r.state, r.url])).toEqual([
      ['c', true, null, null, null],
      ['b', false, 'r#56', 'draft', 'https://x/1'],
      ['a', false, '#55', null, null],
    ]);
  });
});
