import { describe, expect, it } from 'vitest';
import { asTab } from './tabs';

describe('asTab', () => {
  it('keeps the known tabs', () => {
    expect(asTab('transcript')).toBe('transcript');
    expect(asTab('diff')).toBe('diff');
    expect(asTab('pr')).toBe('pr');
  });
  it('falls back to the transcript for junk', () => {
    expect(asTab('nope')).toBe('transcript');
    expect(asTab(undefined)).toBe('transcript');
  });
});
