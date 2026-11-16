import { describe, expect, it } from 'vitest';
import { fullDistance, SWIPE_REVEAL, swipeAxis, swipeOffset, swipeRelease } from './swipe';

describe('swipe', () => {
  it('picks an axis only past the slop', () => {
    expect(swipeAxis(3, 4)).toBe(null);
    expect(swipeAxis(-20, 5)).toBe('x');
    expect(swipeAxis(4, 20)).toBe('y');
  });
  it('acts at once past over half a phone row, and never inside the button', () => {
    expect(fullDistance(400)).toBeCloseTo(220);
    expect(fullDistance(100)).toBeGreaterThan(SWIPE_REVEAL);
  });
  it('moves left only, from where the drag began, no further than the row', () => {
    expect(swipeOffset(0, 30, 400)).toBe(0);
    expect(swipeOffset(0, -50, 400)).toBe(-50);
    expect(swipeOffset(-SWIPE_REVEAL, 40, 400)).toBe(-SWIPE_REVEAL + 40);
    expect(swipeOffset(0, -900, 400)).toBe(-400);
  });
  it('a short swipe shuts, a partial one opens on the button, a long one acts', () => {
    expect(swipeRelease(-30, 92, 220)).toBe('close');
    expect(swipeRelease(-60, 92, 220)).toBe('open');
    expect(swipeRelease(-150, 92, 220)).toBe('open');
    expect(swipeRelease(-220, 92, 220)).toBe('commit');
  });
});
