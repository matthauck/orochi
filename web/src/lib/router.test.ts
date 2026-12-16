import { describe, expect, it } from 'vitest';
import { formatRoute, parseHash } from './router';

describe('router', () => {
  it('parses inbox, task and pr deep links', () => {
    expect(parseHash('#/inbox')).toEqual({ kind: 'inbox' });
    expect(parseHash('#/task/01JABC')).toEqual({ kind: 'task', id: '01JABC', tab: 'transcript' });
    expect(parseHash('#/pr/github/acme/widgets/42')).toEqual({
      kind: 'pr', ref: { forge: 'github', owner: 'acme', repo: 'widgets', number: 42 },
    });
  });
  it('tolerates trailing slashes, a missing leading slash and a query', () => {
    expect(parseHash('#inbox/')).toEqual({ kind: 'inbox' });
    expect(parseHash('#/task/T1/')).toEqual({ kind: 'task', id: 'T1', tab: 'transcript' });
    expect(parseHash('#/inbox?x=1')).toEqual({ kind: 'inbox' });
  });
  it('parses and formats the task tab', () => {
    expect(parseHash('#/task/T1/diff')).toEqual({ kind: 'task', id: 'T1', tab: 'diff' });
    expect(parseHash('#/task/T1/pr')).toEqual({ kind: 'task', id: 'T1', tab: 'pr' });
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'pr' })).toBe('#/task/T1/pr');
    expect(parseHash('#/task/T1/bogus')).toEqual({ kind: 'none' });
    expect(parseHash('#/task/T1/transcript')).toEqual({ kind: 'task', id: 'T1', tab: 'transcript' });
    expect(parseHash('#/task/T1/nope')).toEqual({ kind: 'none' });
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'diff' })).toBe('#/task/T1/diff');
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'terminal' })).toBe('#/task/T1/terminal');
    expect(parseHash('#/task/T1/terminal')).toEqual({ kind: 'task', id: 'T1', tab: 'terminal' });
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'report' })).toBe('#/task/T1/report');
    expect(parseHash('#/task/T1/report')).toEqual({ kind: 'task', id: 'T1', tab: 'report' });
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'transcript' })).toBe('#/task/T1');
    expect(formatRoute({ kind: 'task', id: 'T1' })).toBe('#/task/T1');
    expect(parseHash(formatRoute({ kind: 'task', id: 'T 1', tab: 'diff' }))).toEqual({ kind: 'task', id: 'T 1', tab: 'diff' });
  });
  it('parses and formats a subagent of a task', () => {
    expect(parseHash('#/task/T1/agent/toolu_01')).toEqual({ kind: 'task', id: 'T1', tab: 'transcript', agent: 'toolu_01' });
    expect(formatRoute({ kind: 'task', id: 'T1', agent: 'toolu_01' })).toBe('#/task/T1/agent/toolu_01');
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'transcript', agent: 'a b' })).toBe('#/task/T1/agent/a%20b');
    // The diff tab has no subagent view: the agent is dropped.
    expect(formatRoute({ kind: 'task', id: 'T1', tab: 'diff', agent: 'x' })).toBe('#/task/T1/diff');
    expect(parseHash('#/task/T1/agent')).toEqual({ kind: 'none' });
    expect(parseHash('#/task/T1/agent/')).toEqual({ kind: 'none' });
    expect(parseHash('#/task/T1/agents/x')).toEqual({ kind: 'none' });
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
  it('parses rules links and round-trips them', () => {
    expect(parseHash('#/rules')).toEqual({ kind: 'rules' });
    expect(parseHash('#/drafts/01JD')).toEqual({ kind: 'none' });
    expect(formatRoute({ kind: 'rules' })).toBe('#/rules');
  });
});

describe('router forge', () => {
  it('parses and formats the forge page', () => {
    expect(parseHash('#/forge')).toEqual({ kind: 'forge' });
    expect(parseHash('#/forge/x')).toEqual({ kind: 'none' });
    expect(formatRoute({ kind: 'forge' })).toBe('#/forge');
  });
});

describe('router repos', () => {
  it('parses and formats the repos page', () => {
    expect(parseHash('#/repos')).toEqual({ kind: 'repos' });
    expect(parseHash('#/repos/')).toEqual({ kind: 'repos' });
    expect(parseHash('#/repos/x')).toEqual({ kind: 'none' });
    expect(formatRoute({ kind: 'repos' })).toBe('#/repos');
  });
});
