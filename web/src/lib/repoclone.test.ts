import { describe, expect, it } from 'vitest';
import { cloneText, cloningRepos } from './repoclone';
import type { Repo } from './types';

describe('cloneText', () => {
  const at = '2026-11-09T00:00:00Z';
  it('is null when ready', () => expect(cloneText(null)).toBeNull());
  it('shows phase, percent and git label', () => {
    expect(cloneText({ state: 'cloning', phase: 'clone', percent: 43, message: 'Receiving objects', started_at: at })).toBe('cloning 43% · Receiving objects');
    expect(cloneText({ state: 'cloning', phase: 'worktrees', percent: 50, message: 'worktree 01', started_at: at })).toBe('creating worktrees 50% · worktree 01');
    expect(cloneText({ state: 'cloning', started_at: at })).toBe('cloning');
  });
  it('says failed', () => expect(cloneText({ state: 'failed', error: 'boom', started_at: at })).toBe('clone failed'));
  it('lists only cloning repos', () => {
    const r = (id: string, clone?: Repo['clone']) => ({ id, clone }) as Repo;
    expect(cloningRepos([r('a'), r('b', { state: 'cloning', started_at: at }), r('c', { state: 'failed', started_at: at })]).map((x) => x.id)).toEqual(['b']);
  });
});
