import { describe, expect, it } from 'vitest';
import { detectTouchOnly } from './touch';

describe('detectTouchOnly', () => {
  it('is true only for no-hover coarse pointers', () => {
    expect(detectTouchOnly((q) => ({ matches: q === '(hover: none) and (pointer: coarse)' }))).toBe(true);
    expect(detectTouchOnly(() => ({ matches: false }))).toBe(false);
    expect(detectTouchOnly(undefined)).toBe(false);
    expect(detectTouchOnly(() => { throw new Error('x'); })).toBe(false);
  });
});
