import { describe, expect, it } from 'vitest';
import { fuzzyFilter, fuzzyMatch } from './fuzzy';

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
