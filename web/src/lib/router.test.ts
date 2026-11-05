import { describe, expect, it } from 'vitest';
import { formatRoute, parseHash } from './router';

describe('router', () => {
  it('parses inbox, task and pr deep links', () => {
    expect(parseHash('#/inbox')).toEqual({ kind: 'inbox' });
    expect(parseHash('#/task/01JABC')).toEqual({ kind: 'task', id: '01JABC' });
    expect(parseHash('#/pr/github/acme/widgets/42')).toEqual({
      kind: 'pr', ref: { forge: 'github', owner: 'acme', repo: 'widgets', number: 42 },
    });
  });
  it('tolerates trailing slashes, a missing leading slash and a query', () => {
    expect(parseHash('#inbox/')).toEqual({ kind: 'inbox' });
    expect(parseHash('#/task/T1/')).toEqual({ kind: 'task', id: 'T1' });
    expect(parseHash('#/inbox?x=1')).toEqual({ kind: 'inbox' });
  });
  it('rejects malformed routes', () => {
    for (const h of ['', '#', '#/', '#/task', '#/pr/github/a/b', '#/pr/github/a/b/x', '#/pr/github/a/b/0', '#/nope', '#/task/%E0%A4%A']) {
      expect(parseHash(h)).toEqual({ kind: 'none' });
    }
  });
  it('round-trips, including owners/repos needing escapes', () => {
    const r = { kind: 'pr', ref: { forge: 'ghe', owner: 'my org', repo: 'a.b', number: 7 } } as const;
    expect(parseHash(formatRoute(r))).toEqual(r);
    expect(formatRoute({ kind: 'task', id: 'T 1' })).toBe('#/task/T%201');
    expect(formatRoute({ kind: 'inbox' })).toBe('#/inbox');
    expect(formatRoute({ kind: 'none' })).toBe('');
  });
});

describe('router M4', () => {
  it('parses draft and rules links and round-trips them', () => {
    expect(parseHash('#/drafts/01JD')).toEqual({ kind: 'draft', id: '01JD' });
    expect(parseHash('#/rules')).toEqual({ kind: 'rules' });
    expect(parseHash('#/drafts')).toEqual({ kind: 'none' });
    expect(formatRoute({ kind: 'draft', id: 'D 1' })).toBe('#/drafts/D%201');
    expect(formatRoute({ kind: 'rules' })).toBe('#/rules');
  });
});
