import { describe, expect, it } from 'vitest';
import { fileTree, hiddenBefore, refsFor, splitRows } from './diffmodel';
import { diffFile } from './mockdiff';

describe('diff model', () => {
  const old = Array.from({ length: 30 }, (_, i) => `line ${i + 1}`).join('\n');
  const nu = old.replace('line 5', 'LINE 5').replace('line 25', 'LINE 25');
  const f = diffFile('a.ts', old, nu, 'typescript')!;

  it('mock diff yields two hunks with collapsed context between', () => {
    expect(f.hunks).toHaveLength(2);
    expect(f.additions).toBe(2);
    expect(hiddenBefore(f, 0)).toBe(1);
    expect(hiddenBefore(f, 1)).toBeGreaterThan(5);
  });
  it('splitRows pairs del/add runs', () => {
    const rows = splitRows(f.hunks[0]);
    const changed = rows.find((r) => r.left?.kind === 'del');
    expect(changed?.right?.kind).toBe('add');
  });
  it('refsFor maps views to API refs', () => {
    expect(refsFor({ mode: 'whole', turn: 1, rangeFrom: 0, rangeTo: 0 })).toEqual({ from: 'base', to: 'live' });
    expect(refsFor({ mode: 'turn', turn: 3, rangeFrom: 0, rangeTo: 0 })).toEqual({ from: 'turn:2', to: 'turn:3' });
    expect(refsFor({ mode: 'seen', turn: 1, rangeFrom: 0, rangeTo: 0 })).toEqual({ from: 'seen', to: 'live' });
    expect(refsFor({ mode: 'range', turn: 1, rangeFrom: 1, rangeTo: 0 })).toEqual({ from: 'turn:1', to: 'live' });
  });
  it('fileTree groups by directory', () => {
    const rows = fileTree([f, { ...f, path: 'src/x/b.ts' }, { ...f, path: 'src/x/c.ts' }]);
    expect(rows.map((r) => `${r.kind}:${r.name}`)).toEqual(['dir:src/x', 'file:b.ts', 'file:c.ts', 'file:a.ts']);
  });
});
