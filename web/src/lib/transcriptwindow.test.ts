import { describe, expect, it } from 'vitest';
import { WINDOW_KEEP as KEEP, WINDOW_SLACK as SLACK, windowStart } from './transcriptwindow';

describe('windowStart', () => {
  it('draws a short transcript whole and only the newest blocks of a long one', () => {
    expect(windowStart(null, 10, true)).toBe(0);
    expect(windowStart(null, 5000, true)).toBe(5000 - KEEP);
  });
  it('following the end, it trims once past the slack, so the drawn count stays bounded', () => {
    let start = windowStart(null, 0, true);
    for (let len = 1; len <= 5000; len++) {
      start = windowStart(start, len, true);
      expect(len - start).toBeLessThanOrEqual(KEEP + SLACK);
    }
  });
  it('never trims while the reader is further up', () => {
    expect(windowStart(100, 5000, false)).toBe(100);
  });
  it('stays valid when the list shrinks', () => {
    expect(windowStart(4700, 50, false)).toBe(0);
  });
});
