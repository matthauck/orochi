import { describe, expect, it } from 'vitest';
import { compileRegex, findLabel, findMatches, groupByFile, parseQuery, searchFiles, stepIndex } from './difffind';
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

  it('matches file paths as header (line 0) results, before the file lines', () => {
    const ms = findMatches([fa, fb], 'b.ts');
    expect(ms).toEqual([{ path: 'b.ts', side: 'new', line: 0, start: 0, end: 4 }]);
    const g = findMatches([fa], 'a.ts');
    expect(g[0]).toMatchObject({ path: 'a.ts', line: 0, start: 0 });
    const renamed = { ...fb, path: 'new/name.ts', old_path: 'old/name.ts' };
    const r = findMatches([renamed], 'name');
    expect(r.map((m) => [m.line, m.start])).toEqual([[0, 4], [0, 18]]);
    expect(Array.from(groupByFile(r).keys())).toEqual(['new/name.ts']);
  });
  it('regex mode: smart case, per-line matches, zero-length ignored', () => {
    const lines = (q: string) => findMatches([fa], q, 5000, { regex: true }).filter((m) => m.line > 0 && m.side === 'new').map((m) => m.start);
    expect(lines('be.a')).toEqual([0, 5, 10]);
    expect(lines('Be.a')).toEqual([0]);
    // \S is an escape, not an uppercase letter: still case-insensitive.
    expect(lines('b\\S+a').length).toBeGreaterThan(1);
    expect(findMatches([fa], '^', 5000, { regex: true })).toEqual([]);
    expect(findMatches([fa], 'a*', 5000, { regex: true }).every((m) => m.end > m.start)).toBe(true);
    expect(compileRegex('(')).toBeNull();
  });
  it('invalid regex reports an error instead of throwing', () => {
    const r = searchFiles([fa], '(unclosed', { regex: true });
    expect(r).toMatchObject({ matches: [], error: true });
    expect(findLabel('(unclosed', 0, 0, { error: true })).toBe('invalid regex');
    expect(searchFiles([fa], '(unclosed').error).toBe(false);
  });
  it('caps matches and flags it; label shows N+', () => {
    const text = Array.from({ length: 50 }, () => 'x x x x x x x x x x').join('\n');
    const big = diffFile('big.ts', 'q', text, 'typescript')!;
    const r = searchFiles([big], 'x', { limit: 100 });
    expect(r.matches).toHaveLength(100);
    expect(r.capped).toBe(true);
    expect(searchFiles([big], 'x', { regex: true, limit: 100 }).capped).toBe(true);
    expect(searchFiles([fa], 'alpha').capped).toBe(false);
    expect(findLabel('x', 0, 100, { capped: true })).toBe('1 of 100+');
  });
  it('rejects catastrophic patterns instead of hanging', () => {
    const lines = Array.from({ length: 5000 }, (_, i) => `const v${i} = ${'ab'.repeat(40)}c;`).join('\n');
    const f = diffFile('slow.ts', 'z', lines, 'typescript')!;
    const t = performance.now();
    const r = searchFiles([f], '(a|b|ab)*d', { regex: true, budgetMs: 20 });
    expect(r).toMatchObject({ matches: [], error: true }); // rejected up front: exec cannot be interrupted
    expect(performance.now() - t).toBeLessThan(500);
    expect(compileRegex('(foo|bar)+x')).not.toBeNull();
    expect(compileRegex('(a+)+$')).toBeNull();
  });
});
