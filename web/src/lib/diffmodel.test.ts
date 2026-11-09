import { describe, expect, it } from 'vitest';
import {
  anchorKey, expandGap, fileTree, gapAt, gapLines, heldVersion, hiddenBefore, isStale, navItems, parseAnchorKey, rangeKeys, rangeOf, reachHead, refsFor, splitRows,
  stepCursor, stepHead,
} from './diffmodel';
import type { DiffFile } from './types';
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

describe('line cursor + selection', () => {
  const f = (path: string, lines: Array<[string, number | null, number | null, string]>): DiffFile => ({
    path, old_path: null, status: 'modified', language: null, binary: false, additions: 0, deletions: 0,
    hunks: [{ old_start: 1, old_lines: 1, new_start: 1, new_lines: 1, header: '', lines: lines.map(([kind, old, nw, text]) => ({ kind: kind as 'ctx', old, new: nw, text })) }],
  });
  const files = [
    f('a.rs', [['ctx', 1, 1, 'one'], ['del', 2, null, 'two'], ['add', null, 2, 'TWO'], ['add', null, 3, 'THREE'], ['ctx', 3, 4, 'four']]),
    f('b.rs', [['ctx', 1, 1, 'x']]),
  ];
  const items = navItems(files);
  it('walks unified order, clamped', () => {
    expect(items.map((i) => anchorKey(i))).toEqual(['a.rs:new:1', 'a.rs:old:2', 'a.rs:new:2', 'a.rs:new:3', 'a.rs:new:4', 'b.rs:new:1']);
    expect(stepCursor(items, null, 1)?.line).toBe(1);
    expect(stepCursor(items, { path: 'b.rs', side: 'new', line: 1 }, 1)?.path).toBe('b.rs');
    expect(stepCursor(items, { path: 'a.rs', side: 'new', line: 1 }, 1)).toMatchObject({ side: 'old', line: 2 });
  });
  it('extends along one side and stops at gaps / other files', () => {
    const a = { path: 'a.rs', side: 'new' as const, line: 2 };
    expect(stepHead(items, a, a, 1).line).toBe(3);
    expect(stepHead(items, a, { ...a, line: 4 }, 1).line).toBe(4);
    expect(stepHead(items, a, a, -1).line).toBe(1);
    const gap = navItems([f('g.rs', [['ctx', 1, 1, 'p'], ['ctx', 5, 5, 'q']])]);
    const g = { path: 'g.rs', side: 'new' as const, line: 1 };
    expect(stepHead(gap, g, g, 1)).toEqual(g);
  });
  it('rangeOf gives quote lines; reachHead clamps to contiguity and side', () => {
    const r = rangeOf(items, { path: 'a.rs', side: 'new', line: 4 }, { path: 'a.rs', side: 'new', line: 2 });
    expect(r).toMatchObject({ start: 2, end: 4, quote: ['TWO', 'THREE', 'four'] });
    expect(rangeOf(items, { path: 'a.rs', side: 'new', line: 1 }, { path: 'b.rs', side: 'new', line: 1 })).toBeNull();
    expect(reachHead(items, { path: 'a.rs', side: 'new', line: 1 }, { path: 'a.rs', side: 'new', line: 4 }).line).toBe(4);
    expect(reachHead(items, { path: 'a.rs', side: 'new', line: 1 }, { path: 'a.rs', side: 'old', line: 2 }).line).toBe(1);
    expect(rangeKeys({ path: 'a.rs', side: 'new', start: 2, end: 3 })).toEqual(['a.rs:new:2', 'a.rs:new:3']);
    expect(parseAnchorKey('src/a:b.rs:old:12')).toEqual({ path: 'src/a:b.rs', side: 'old', line: 12 });
  });

  it('gap math: head, mid and tail gaps with revealed lines', () => {
    const old = Array.from({ length: 30 }, (_, i) => `line ${i + 1}`).join('\n');
    const f = diffFile('a.ts', old, old.replace('line 5', 'LINE 5').replace('line 25', 'LINE 25'), 'typescript')!;
    const g0 = gapAt(f, 0)!;
    expect(g0).toMatchObject({ kind: 'head', newFrom: 1, size: hiddenBefore(f, 0) });
    const g1 = gapAt(f, 1)!;
    expect(g1.kind).toBe('mid');
    expect(g1.size).toBe(hiddenBefore(f, 1));
    expect(g1.newFrom).toBe(g1.oldFrom);
    const tail = gapAt(f, 2, 30)!;
    expect(tail.kind).toBe('tail');
    expect(tail.newFrom + tail.size! - 1).toBe(30);
    expect(gapAt(f, 2, f.hunks[1].new_start + f.hunks[1].new_lines - 1)).toBeNull();
    expect(gapAt(f, 2)!.size).toBeNull();

    const text = (n: number) => `line ${n}`;
    const up = expandGap(g1, { top: 0, bottom: 0 }, 'up', 3)!;
    expect(up.end).toBe(g1.newFrom + g1.size! - 1);
    expect(up.end - up.start + 1).toBe(3);
    const down = expandGap(g1, up.state, 'down', 2)!;
    expect(down.start).toBe(g1.newFrom);
    const v = gapLines(g1, down.state, text);
    expect(v.top.map((l) => l.new)).toEqual([g1.newFrom, g1.newFrom + 1]);
    expect(v.bottom).toHaveLength(3);
    expect(v.bottom[2].new).toBe(g1.newFrom + g1.size! - 1);
    expect(v.remaining).toBe(g1.size! - 5);
    const all = expandGap(g1, down.state, 'all')!;
    expect(gapLines(g1, all.state, text).remaining).toBe(0);
    expect(expandGap(g1, all.state, 'up')).toBeNull();
    // the head gap only grows upward
    expect(expandGap(g0, { top: 0, bottom: 0 }, 'down')!.state).toEqual({ top: 0, bottom: g0.size });
  });
});

describe('freeze helpers', () => {
  it('holds the version seen at freeze time and releases it', () => {
    expect(heldVersion(null, true, 4)).toBe(4);
    expect(heldVersion(4, true, 7)).toBe(4);
    expect(heldVersion(4, false, 7)).toBeNull();
  });
  it('is stale only when held and the live version moved on', () => {
    expect(isStale(null, 7)).toBe(false);
    expect(isStale(4, 4)).toBe(false);
    expect(isStale(4, 7)).toBe(true);
  });
});
