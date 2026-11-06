import { describe, expect, it } from 'vitest';
import { hashFor, indexForKey, indexForRoute, isOpenRow, openTarget, resolveCursor, routeEquals, stepCursor } from './nav';

const task = (id: string) => ({ pr: null, taskId: id });
const pr = (n: number) => ({ pr: { forge: 'github', owner: 'o', repo: 'r', number: n }, taskId: null });

describe('openTarget / isOpenRow', () => {
  it('pr wins over task', () => {
    expect(openTarget({ pr: pr(1).pr, taskId: 'T1' })).toEqual({ kind: 'pr', ref: pr(1).pr });
  });
  it('a task row is the open row when its task is open', () => {
    expect(isOpenRow(task('T1'), { kind: 'task', id: 'T1' })).toBe(true);
  });
  it('matches prs by ref and never matches inbox/none/rules', () => {
    expect(isOpenRow(pr(3), { kind: 'pr', ref: { forge: 'github', owner: 'o', repo: 'r', number: 3 } })).toBe(true);
    expect(isOpenRow(pr(3), { kind: 'pr', ref: { forge: 'github', owner: 'o', repo: 'r', number: 4 } })).toBe(false);
    expect(isOpenRow(task('T1'), { kind: 'none' })).toBe(false);
    expect(isOpenRow(task('T1'), { kind: 'inbox' })).toBe(false);
  });
  it('indexForRoute finds the row for the route', () => {
    const rows = [pr(1), task('T1')];
    expect(indexForRoute(rows, { kind: 'task', id: 'T1' })).toBe(1);
    expect(indexForRoute(rows, { kind: 'task', id: 'T9' })).toBe(-1);
  });
});

describe('routeEquals / hashFor', () => {
  it('compares by value', () => {
    expect(routeEquals({ kind: 'task', id: 'a' }, { kind: 'task', id: 'a' })).toBe(true);
    expect(routeEquals({ kind: 'task', id: 'a' }, { kind: 'rules' })).toBe(false);
    expect(routeEquals({ kind: 'none' }, { kind: 'none' })).toBe(true);
  });
  it('none maps to #/', () => {
    expect(hashFor({ kind: 'none' })).toBe('#/');
    expect(hashFor({ kind: 'task', id: 'T2' })).toBe('#/task/T2');
  });
});

describe('resolveCursor', () => {
  it('follows the key when rows are inserted above', () => {
    expect(resolveCursor(['new', 'a', 'b', 'c'], 'b', 1)).toBe(2);
  });
  it('takes the neighbour at the same index when its row is removed', () => {
    expect(resolveCursor(['a', 'c'], 'b', 1)).toBe(1);
    expect(resolveCursor(['a'], 'b', 1)).toBe(0);
  });
  it('is -1 for an empty list and 0 for a null key at index 0', () => {
    expect(resolveCursor([], 'a', 0)).toBe(-1);
    expect(resolveCursor(['a', 'b'], null, 0)).toBe(0);
  });
  it('stepCursor clamps at both ends', () => {
    expect(stepCursor(['a', 'b', 'c'], 'c', 2, 1)).toBe(2);
    expect(stepCursor(['a', 'b', 'c'], 'a', 0, -1)).toBe(0);
    expect(stepCursor(['a', 'b', 'c'], 'a', 0, 1)).toBe(1);
  });
});

describe('opening a PR row once a session exists on it', () => {
  const ref = { forge: 'github', owner: 'o', repo: 'r', number: 7 };
  it('a PR row opens the PR even when it also carries a task, and a rebuilt row is still the open row', () => {
    const row = { pr: ref, taskId: 'T1' };
    expect(openTarget(row)).toEqual({ kind: 'pr', ref });
    expect(isOpenRow({ ...row }, { kind: 'pr', ref: { ...ref } })).toBe(true);
    expect(isOpenRow({ ...row }, { kind: 'task', id: 'T1' })).toBe(false);
  });
});

describe('indexForKey', () => {
  it('finds a row by key, not identity, so rows from another build resolve', () => {
    const a = [{ key: 'i:a' }, { key: 'i:b' }];
    const rebuilt = a.map((r) => ({ ...r }));
    expect(a.indexOf(rebuilt[1])).toBe(-1);
    expect(indexForKey(a, rebuilt[1].key)).toBe(1);
    expect(indexForKey(a, 'i:zzz')).toBe(-1);
  });
});
