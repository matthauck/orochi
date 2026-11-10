import { describe, expect, it } from 'vitest';
import { placeTip } from './fastTip';
import { clampTreeWidth, TREE_MIN } from './treewidth';
import { pageRows } from './paging';
import { stepFileBy } from './diffmodel';

describe('placeTip', () => {
  const vp = { w: 800, h: 600 };
  it('sits below the anchor', () => {
    expect(placeTip({ left: 100, top: 50, bottom: 70 }, { w: 200, h: 24 }, vp)).toEqual({ left: 100, top: 74 });
  });
  it('flips above near the bottom and clamps to the right edge', () => {
    expect(placeTip({ left: 700, top: 560, bottom: 580 }, { w: 300, h: 24 }, vp)).toEqual({ left: 492, top: 532 });
  });
});

describe('clampTreeWidth', () => {
  it('clamps between the minimum and half the container', () => {
    expect(clampTreeWidth(50, 1000)).toBe(TREE_MIN);
    expect(clampTreeWidth(900, 1000)).toBe(500);
    expect(clampTreeWidth(300, 1000)).toBe(300);
    expect(clampTreeWidth(300, 200)).toBe(TREE_MIN);
  });
});

describe('pageRows / stepFileBy', () => {
  it('falls back without a box', () => expect(pageRows(null, '.x')).toBe(8));
  it('steps by a page, clamped, entering from the near end', () => {
    const p = ['a', 'b', 'c', 'd', 'e'];
    expect(stepFileBy(p, 'b', 3)).toBe('e');
    expect(stepFileBy(p, 'b', 9)).toBe('e');
    expect(stepFileBy(p, 'b', -9)).toBe('a');
    expect(stepFileBy(p, null, 4)).toBe('a');
    expect(stepFileBy(p, null, -4)).toBe('e');
  });
});
