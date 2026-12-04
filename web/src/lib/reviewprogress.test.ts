import { describe, expect, it } from 'vitest';
import { reviewProgress } from './reviewprogress';

describe('reviewProgress', () => {
  it('is a plain count before anything is viewed', () => {
    expect(reviewProgress(33, 0)).toBe('33 files');
    expect(reviewProgress(1, 0)).toBe('1 file');
    expect(reviewProgress(0, 0)).toBe('0 files');
  });
  it('counts what is left while reviewing', () => {
    expect(reviewProgress(33, 12)).toBe('21 of 33 files left');
    expect(reviewProgress(2, 1)).toBe('1 of 2 files left');
  });
  it('says when everything is viewed', () => {
    expect(reviewProgress(33, 33)).toBe('all 33 files viewed');
    expect(reviewProgress(1, 1)).toBe('1 file viewed');
    expect(reviewProgress(3, 5)).toBe('all 3 files viewed');
  });
});
