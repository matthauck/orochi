import { describe, expect, it } from 'vitest';
import { findLabel, findMatches, parseQuery, stepIndex } from './difffind';
import { diffFile } from './mockdiff';

describe('in-app find', () => {
  const old = ['alpha', 'Beta beta', 'gamma', 'delta'].join('\n');
  const nu = ['alpha', 'Beta beta BETA', 'gamma changed', 'delta'].join('\n');
  const fa = diffFile('a.ts', old, nu, 'typescript')!;
  const fb = diffFile('b.ts', 'one\ntwo gamma', 'one\ntwo gamma\nthree gamma', 'typescript')!;

  it('is case-insensitive unless the query has uppercase', () => {
    expect(parseQuery('beta')).toEqual({ needle: 'beta', cs: false });
    expect(parseQuery('Beta')).toEqual({ needle: 'Beta', cs: true });
    expect(parseQuery('')).toBeNull();
    expect(parseQuery('  ')).toBeNull();
    const lower = findMatches([fa], 'beta');
    expect(lower.filter((m) => m.side === 'new').map((m) => [m.start, m.end])).toEqual([[0, 4], [5, 9], [10, 14]]);
    expect(findMatches([fa], 'Beta').filter((m) => m.side === 'new').map((m) => m.start)).toEqual([0]);
  });
  it('matches in display order across files, with line anchors', () => {
    const ms = findMatches([fa, fb], 'gamma');
    const paths = ms.map((m) => m.path);
    expect(paths.indexOf('b.ts')).toBeGreaterThan(paths.lastIndexOf('a.ts'));
    expect(ms.filter((m) => m.path === 'b.ts').map((m) => m.line)).toContain(3);
  });
  it('does not overlap and respects the limit', () => {
    const f = diffFile('c.ts', 'x', 'aaaa', 'typescript')!;
    expect(findMatches([f], 'aa').map((m) => m.start)).toEqual([0, 2]);
    expect(findMatches([fa, fb], 'a', 2)).toHaveLength(2);
  });
  it('empty query finds nothing', () => {
    expect(findMatches([fa], '')).toEqual([]);
  });
  it('steps with wrap and labels the count', () => {
    expect(stepIndex(2, 3, 1)).toBe(0);
    expect(stepIndex(0, 3, -1)).toBe(2);
    expect(stepIndex(0, 0, 1)).toBe(0);
    expect(findLabel('x', 0, 4)).toBe('1 of 4');
    expect(findLabel('x', 0, 0)).toBe('no matches');
    expect(findLabel('', 0, 0)).toBe('');
  });
});
