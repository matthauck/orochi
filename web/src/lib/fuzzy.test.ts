import { describe, expect, it } from 'vitest';
import { fuzzyBest, fuzzyFilter, fuzzyFilterFields, fuzzyMatch, highlightRuns } from './fuzzy';

describe('fuzzyMatch', () => {
  it('matches subsequences case-insensitively and returns indices', () => {
    const r = fuzzyMatch('ntk', 'New Task');
    expect(r).not.toBeNull();
    expect(r!.indices).toEqual([0, 4, 7]);
  });
  it('rejects non-subsequences', () => {
    expect(fuzzyMatch('xyz', 'New Task')).toBeNull();
    expect(fuzzyMatch('ab', 'ba')).toBeNull();
  });
  it('empty query matches everything', () => {
    expect(fuzzyMatch('', 'anything')).toEqual({ score: 0, indices: [] });
  });
  it('prefers prefixes, consecutive runs and word starts', () => {
    const exact = fuzzyMatch('diff', 'Diff')!.score;
    const prefix = fuzzyMatch('diff', 'Diff: next file')!.score;
    const scattered = fuzzyMatch('diff', 'dummy iffy folder fx')!.score;
    expect(exact).toBeGreaterThan(prefix);
    expect(prefix).toBeGreaterThan(scattered);
    expect(fuzzyMatch('tab', 'Tab: Transcript')!.score).toBeGreaterThan(fuzzyMatch('tab', 'Mark stable')!.score);
  });
});

describe('fuzzyFilter', () => {
  const cmds = ['Command palette', 'Diff: next file', 'Diff: previous file', 'New task…', 'Mark done'];
  it('ranks best first and drops misses', () => {
    const r = fuzzyFilter(cmds, 'nf', (s) => s).map((x) => x.item);
    expect(r[0]).toBe('Diff: next file');
    expect(r).not.toContain('Mark done');
  });
  it('keeps original order with an empty query', () => {
    expect(fuzzyFilter(cmds, '', (s) => s).map((x) => x.item)).toEqual(cmds);
  });
  it('respects the limit', () => {
    expect(fuzzyFilter(cmds, '', (s) => s, 2)).toHaveLength(2);
  });
});

describe('fuzzyBest / fuzzyFilterFields', () => {
  const prs = [
    { title: 'Fix flaky retry test', ref: 'acme/api#12', login: '@alice' },
    { title: 'Bump deps', ref: 'acme/web#7', login: '@matthauck' },
    { title: 'Tidy readme', ref: 'acme/docs#99', login: '@bob' },
  ];
  const fields = (p: (typeof prs)[number]) => [p.title, p.ref, p.login];
  it('reports which field matched and the indices inside it', () => {
    expect(fuzzyBest('mhau', ['Bump deps', 'acme/web#7', '@matthauck'])).toMatchObject({ field: 2, indices: [1, 5, 6, 7] });
    expect(fuzzyBest('web#7', ['Bump deps', 'acme/web#7', '@x'])).toMatchObject({ field: 1 });
    expect(fuzzyBest('zzz', ['a', 'b'])).toBeNull();
    expect(fuzzyBest('', ['a'])).toEqual({ score: 0, field: 0, indices: [] });
  });
  it('ranks an author by login, full or partial', () => {
    expect(fuzzyFilterFields(prs, 'matthauck', fields)[0].item.login).toBe('@matthauck');
    expect(fuzzyFilterFields(prs, 'mhau', fields).map((r) => r.item.login)).toEqual(['@matthauck']);
  });
  it('matches owner/repo#number and titles', () => {
    expect(fuzzyFilterFields(prs, 'acme/api#12', fields)[0].item.title).toBe('Fix flaky retry test');
    expect(fuzzyFilterFields(prs, 'readme', fields)[0].match.field).toBe(0);
  });
});

describe('highlightRuns', () => {
  it('splits text into matched and unmatched runs', () => {
    expect(highlightRuns('New Task', [0, 4, 7])).toEqual([
      { text: 'N', hit: true }, { text: 'ew ', hit: false }, { text: 'T', hit: true }, { text: 'as', hit: false }, { text: 'k', hit: true },
    ]);
    expect(highlightRuns('abc', [])).toEqual([{ text: 'abc', hit: false }]);
    expect(highlightRuns('', [])).toEqual([]);
  });
});

describe('word-aware ranking', () => {
  it('ranks a whole-word match over a word prefix over a scattered one', () => {
    const items = ['PR: start work task', 'Prune stale sessions', 'Go to PRs'];
    const r = fuzzyFilter(items, 'prs', (x) => x).map((x) => x.item);
    expect(r[0]).toBe('Go to PRs');
    const w = fuzzyMatch('pr', 'Go to PRs')!;
    expect(w.indices).toEqual([6, 7]);
    expect(fuzzyMatch('pr', 'Go to PRs')!.score).toBeGreaterThan(fuzzyMatch('pr', 'Open sPaRk')!.score);
  });
  it('whole word beats a longer word with the same prefix', () => {
    expect(fuzzyMatch('pr', 'Go to PR')!.score).toBeGreaterThan(fuzzyMatch('pr', 'Go to PRs')!.score);
  });
});
