import { describe, expect, it } from 'vitest';
import { emptySeenRows, rowIdentities, trackSeenRows, type SeenRows } from './lists';
import type { PrRef } from './types';

type Row = { key: string; taskId: string | null; pr: PrRef | null };
const pr = (n: number): PrRef => ({ forge: 'gh', owner: 'o', repo: 'r', number: n });
const task = (id: string): Row => ({ key: `t:${id}`, taskId: id, pr: null });
const taskItem = (id: string, p: PrRef | null = null): Row => ({ key: `i:${id}`, taskId: id, pr: p });
const permItem = (perm: string, taskId: string): Row => ({ key: `i:${perm}`, taskId, pr: null });
const prItem = (p: PrRef, taskId: string | null = null): Row => ({ key: `i:pr:gh:o/r#${p.number}`, taskId, pr: p });

const V = 'view';
/** Render a sequence of row lists; the last one shifted the list to keep `anchor` in place. */
function run(renders: Row[][], anchor: string, lastView = V): boolean {
  let seen: SeenRows = emptySeenRows();
  let last = false;
  renders.forEach((rows, i) => {
    const final = i === renders.length - 1;
    const r = trackSeenRows(seen, 'inbox', final ? lastView : V, rows, final ? anchor : null);
    seen = r.seen;
    last = r.newAbove;
  });
  return last;
}

describe('rowIdentities', () => {
  it('names the task and the PR a row is about', () => {
    expect(rowIdentities(prItem(pr(1), 'T'))).toEqual(['task:T', 'pr:gh/o/r#1']);
    expect(rowIdentities(task('T'))).toEqual(['task:T']);
    expect(rowIdentities({ key: 'x', taskId: null, pr: null })).toEqual(['key:x']);
  });
});

describe('trackSeenRows: new items above', () => {
  it('flags a row that was never in this list view', () => {
    expect(run([[taskItem('A')], [taskItem('B'), taskItem('A')]], 'i:A')).toBe(true);
  });
  it('not when nothing shifted', () => {
    let seen = emptySeenRows();
    seen = trackSeenRows(seen, 'inbox', V, [taskItem('A')], null).seen;
    expect(trackSeenRows(seen, 'inbox', V, [taskItem('B'), taskItem('A')], null).newAbove).toBe(false);
  });
  it('not on the first render (nothing known yet)', () => {
    expect(run([[taskItem('B'), taskItem('A')]], 'i:A')).toBe(false);
  });
  it('not for a row below the anchor', () => {
    expect(run([[taskItem('A')], [taskItem('A'), taskItem('B')]], 'i:A')).toBe(false);
  });
  it('not when a PR row is replaced by its linked task item (Store::inbox dedupe)', () => {
    expect(run([[prItem(pr(1)), taskItem('A')], [taskItem('T', pr(1)), taskItem('A')]], 'i:A')).toBe(false);
  });
  it('not when a task item becomes a permission item and back', () => {
    expect(run([[taskItem('T'), taskItem('A')], [permItem('P1', 'T'), taskItem('A')]], 'i:A')).toBe(false);
    expect(run([[taskItem('T'), taskItem('A')], [permItem('P1', 'T'), taskItem('A')], [taskItem('T'), taskItem('A')]], 'i:A')).toBe(false);
  });
  it('not when a row drops out for a refresh and comes back', () => {
    expect(run([[prItem(pr(1)), taskItem('A')], [taskItem('A')], [prItem(pr(1)), taskItem('A')]], 'i:A')).toBe(false);
  });
  it('not after an intermediate empty / loading render', () => {
    expect(run([[taskItem('B'), taskItem('A')], [], [taskItem('B'), taskItem('A')]], 'i:A')).toBe(false);
  });
  it('not for a row hidden by a filter and shown again', () => {
    expect(run([[taskItem('B'), taskItem('A')], [taskItem('A')], [taskItem('B'), taskItem('A')]], 'i:A')).toBe(false);
  });
  it('not when the view itself changed (filter, sort, collapsed sections)', () => {
    expect(run([[taskItem('A')], [taskItem('B'), taskItem('A')]], 'i:A', 'other view')).toBe(false);
  });
  it("another list view's rows do not count as seen here", () => {
    let seen = emptySeenRows();
    seen = trackSeenRows(seen, 'tasks', V, [task('B')], null).seen;
    seen = trackSeenRows(seen, 'inbox', V, [taskItem('A')], null).seen;
    expect(trackSeenRows(seen, 'inbox', V, [taskItem('B'), taskItem('A')], 'i:A').newAbove).toBe(true);
  });
  it('a genuinely new row next to re-keyed ones is still flagged', () => {
    expect(run([[prItem(pr(1)), taskItem('A')], [taskItem('T', pr(1)), taskItem('N'), taskItem('A')]], 'i:A')).toBe(true);
  });
});
