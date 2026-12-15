import { describe, expect, it } from 'vitest';
import {
  anchorKey, expandGap, fileTree, gapAt, gapLines, heldVersion, hiddenBefore, isStale, pinnedTurn, pinRefs, navItems, parseAnchorKey, rangeKeys, rangeOf, reachHead, refsFor, splitRows,
  cursorRows, headerAnchor, isHeaderAnchor, snapToRows, stepFile, stepCursor, stepHead, fileSig, groupBySince, isImmutable, isLive, parseViewed, pickCommit, pickTurn, sumStats, turnsShown, unviewedPlan, viewedFileAt, viewedKey,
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
    expect(refsFor({ mode: 'unviewed', turn: 1, rangeFrom: 0, rangeTo: 0 })).toEqual({ from: 'base', to: 'live' });
    expect(refsFor({ mode: 'commits', turn: 1, rangeFrom: 0, rangeTo: 0 })).toEqual({ from: 'head', to: 'live' });
    expect(refsFor({ mode: 'commits', turn: 1, rangeFrom: 0, rangeTo: 0, commit: { from: 'commit:a', to: 'commit:b', shas: ['b'], uncommitted: false } })).toEqual({ from: 'commit:a', to: 'commit:b' });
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
  it('pins the base too, so a rebase during a freeze neither reloads nor goes unnoticed', () => {
    expect(heldVersion(null, true, 'main|abc')).toBe('main|abc');
    expect(heldVersion('main|abc', true, 'main|def')).toBe('main|abc');
    expect(isStale('main|abc', 'main|def')).toBe(true);
  });
  it('pins live views to the turn frozen at', () => {
    const whole = { from: 'base', to: 'live' };
    expect(pinnedTurn(whole, 3)).toBe(3);
    expect(pinRefs(whole, 3)).toEqual({ from: 'base', to: 'turn:3' });
    expect(pinnedTurn({ from: 'turn:1', to: 'live' }, 3)).toBe(3);
    expect(pinRefs(whole, null)).toBe(whole);
  });
  it('does not pin what a turn snapshot cannot stand in for', () => {
    expect(pinnedTurn({ from: 'base', to: 'live' }, null)).toBeNull(); // no snapshot yet
    expect(pinnedTurn({ from: 'head', to: 'live' }, 3)).toBeNull(); // uncommitted changes
    expect(pinnedTurn({ from: 'turn:3', to: 'live' }, 3)).toBeNull(); // would be empty
    expect(pinnedTurn({ from: 'turn:1', to: 'turn:2' }, 3)).toBeNull(); // not live
  });
});

describe('turns / commits pickers', () => {
  const v = { mode: 'whole' as const, turn: 1, rangeFrom: 0, rangeTo: 0 };
  it('click picks one turn, shift-click extends to a range', () => {
    const one = pickTurn(v, 3, false);
    expect(one).toMatchObject({ mode: 'turn', turn: 3 });
    const r = pickTurn(one, 5, true);
    expect(r).toMatchObject({ mode: 'range', rangeFrom: 2, rangeTo: 5 });
    expect(refsFor(r)).toEqual({ from: 'turn:2', to: 'turn:5' });
    expect(turnsShown(r, 6)).toEqual([3, 5]);
    expect(pickTurn(r, 1, true)).toMatchObject({ mode: 'range', rangeFrom: 0, rangeTo: 5 });
    expect(pickTurn(r, 4, false)).toMatchObject({ mode: 'turn', turn: 4 });
    expect(pickTurn(one, 3, true)).toMatchObject({ mode: 'turn', turn: 3 });
  });
  it('commits: one commit, a range, and the uncommitted row', () => {
    const cs = [{ sha: 'a', parent: 'p' }, { sha: 'b', parent: 'a' }, { sha: 'c', parent: 'b' }];
    const one = pickCommit(cs, null, 1, false);
    expect(one).toEqual({ from: 'commit:a', to: 'commit:b', shas: ['b'], uncommitted: false });
    expect(pickCommit(cs, one, 2, true)).toEqual({ from: 'commit:a', to: 'commit:c', shas: ['b', 'c'], uncommitted: false });
    expect(pickCommit(cs, one, 3, false)).toEqual({ from: 'head', to: 'live', shas: [], uncommitted: true });
    expect(pickCommit(cs, one, 3, true)).toEqual({ from: 'commit:a', to: 'live', shas: ['b', 'c'], uncommitted: true });
    // Shift-click from the uncommitted row back to the first commit.
    expect(pickCommit(cs, null, 0, true)).toEqual({ from: 'commit:p', to: 'live', shas: ['a', 'b', 'c'], uncommitted: true });
    expect(pickCommit([{ sha: 'r', parent: null }], null, 0, false).from).toBe('base');
  });
  it('immutability and liveness', () => {
    expect(isImmutable('commit:a', 'commit:b')).toBe(true);
    expect(isImmutable('turn:1', 'turn:2')).toBe(true);
    expect(isImmutable('head', 'live')).toBe(false);
    expect(isLive({ ...v, mode: 'commits' })).toBe(true);
    expect(isLive({ ...v, mode: 'turn' })).toBe(false);
  });
});

describe('viewed marks and the unviewed view', () => {
  const file = (path: string, additions: number) => ({ path, status: 'modified', additions, deletions: 0, hunks: [], binary: false, language: null }) as never as DiffFile;
  it('keys the whole change apart from other views', () => {
    expect(viewedKey('T', 'base', 'live')).toBe('orochi.viewed.T');
    expect(viewedKey('T', 'turn:1', 'turn:2')).toBe('orochi.viewed.T|turn:1|turn:2');
  });
  it('migrates old string marks', () => {
    expect(parseViewed('{"a":"sig","b":{"sig":"s2","turn":3}}')).toEqual({ a: { sig: 'sig', turn: null }, b: { sig: 's2', turn: 3 } });
    expect(parseViewed('not json')).toEqual({});
    expect(parseViewed(null)).toEqual({});
  });
  it('splits files into fresh, changed since viewed, and hidden', () => {
    const a = file('a', 1), b = file('b', 2), c = file('c', 3), d = file('d', 4);
    const plan = unviewedPlan([a, b, c, d], {
      b: { sig: fileSig(b), turn: 2 },
      c: { sig: 'old', turn: 2 },
      d: { sig: 'old', turn: null },
    });
    expect(plan.fresh.map((f) => f.path)).toEqual(['a']);
    expect(plan.hidden.map((f) => f.path)).toEqual(['b']);
    expect([...plan.changed]).toEqual([['c', 2], ['d', null]]);
    expect([...groupBySince(plan.changed)]).toEqual([[2, ['c']], [null, ['d']]]);
    expect(sumStats([a, c])).toEqual({ files: 2, additions: 4, deletions: 0 });
  });
});

describe('cursor rows and file stepping', () => {
  const old = Array.from({ length: 30 }, (_, i) => `line ${i + 1}`).join('\n');
  const fa = diffFile('a.ts', old, old.replace('line 5', 'LINE 5'), 'typescript')!;
  const fb = diffFile('b.ts', old, old.replace('line 7', 'LINE 7'), 'typescript')!;
  const fc = diffFile('c.ts', old, old.replace('line 9', 'LINE 9'), 'typescript')!;
  const none = () => false;

  it('one header row per file, then its lines', () => {
    const rows = cursorRows([fa, fb], none);
    expect(rows.filter((r) => r.header).map((r) => r.path)).toEqual(['a.ts', 'b.ts']);
    expect(rows[0]).toMatchObject({ path: 'a.ts', line: 0, header: true });
    expect(rows[1].header).toBe(false);
    expect(rows.length).toBe(2 + navItems([fa, fb]).length);
  });
  it('a collapsed file is a single row that j / k step over', () => {
    const rows = cursorRows([fa, fb, fc], (f) => f.path === 'b.ts');
    expect(rows.filter((r) => r.path === 'b.ts')).toHaveLength(1);
    const lastA = rows.filter((r) => r.path === 'a.ts').at(-1)!;
    const hb = stepCursor(rows, lastA, 1)!;
    expect(hb).toMatchObject({ path: 'b.ts', header: true });
    const hc = stepCursor(rows, hb, 1)!;
    expect(hc).toMatchObject({ path: 'c.ts', header: true });
    expect(stepCursor(rows, hc, -1)).toMatchObject({ path: 'b.ts', header: true });
    expect(stepCursor(rows, rows[0], -1)).toBe(rows[0]);
    expect(stepCursor(rows, rows.at(-1)!, 1)).toBe(rows.at(-1));
  });
  it('a cursor on a line of a file that just collapsed snaps to its header', () => {
    const open = cursorRows([fa, fb], none);
    const line = open.find((r) => r.path === 'b.ts' && !r.header)!;
    const rows = cursorRows([fa, fb], (f) => f.path === 'b.ts');
    expect(snapToRows(rows, line)).toMatchObject({ path: 'b.ts', header: true });
    expect(snapToRows(rows, { path: 'gone.ts', side: 'new', line: 3 })).toBeNull();
    expect(snapToRows(rows, null)).toBeNull();
  });
  it('header anchors are line 0', () => {
    expect(isHeaderAnchor(headerAnchor('x'))).toBe(true);
    expect(isHeaderAnchor({ path: 'x', side: 'new', line: 4 })).toBe(false);
    expect(navItems([fa]).some((i) => i.line === 0)).toBe(false);
  });
  it('stepFile goes next / previous; back from mid-file lands on the file itself first', () => {
    const p = ['a', 'b', 'c'];
    expect(stepFile(p, 'b', 1)).toBe('c');
    expect(stepFile(p, 'b', -1)).toBe('a');
    expect(stepFile(p, 'b', -1, false)).toBe('b');
    expect(stepFile(p, 'c', 1)).toBe('c');
    expect(stepFile(p, 'a', -1)).toBe('a');
    expect(stepFile(p, null, 1)).toBe('a');
    expect(stepFile(p, null, -1)).toBe('c');
    expect(stepFile([], 'a', 1)).toBeNull();
  });
});

describe('viewedFileAt', () => {
  const files = [{ path: 'a' }, { path: 'b' }];
  it('returns the file only when it is marked viewed', () => {
    expect(viewedFileAt(files, (f) => f.path === 'a', 'a')).toBe(files[0]);
    expect(viewedFileAt(files, (f) => f.path === 'a', 'b')).toBeUndefined();
    expect(viewedFileAt(files, () => true, 'zz')).toBeUndefined();
  });
});
