import { describe, expect, it } from 'vitest';
import { asTab } from './tabs';

describe('asTab', () => {
  it('keeps the known tabs', () => {
    expect(asTab('transcript')).toBe('transcript');
    expect(asTab('diff')).toBe('diff');
  });
  it('falls back to the transcript for the removed pr tab and junk', () => {
    expect(asTab('pr')).toBe('transcript');
    expect(asTab(undefined)).toBe('transcript');
  });
});
