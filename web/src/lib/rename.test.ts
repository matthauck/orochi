import { describe, expect, it } from 'vitest';
import { cleanTitle, MAX_TITLE } from './rename';

describe('cleanTitle', () => {
  it('trims', () => expect(cleanTitle('  hi there ')).toEqual({ ok: true, title: 'hi there' }));
  it('rejects empty and whitespace', () => {
    expect(cleanTitle('').ok).toBe(false);
    expect(cleanTitle('   ').ok).toBe(false);
  });
  it('rejects newlines', () => expect(cleanTitle('a\nb').ok).toBe(false));
  it('limits length', () => {
    expect(cleanTitle('x'.repeat(MAX_TITLE)).ok).toBe(true);
    expect(cleanTitle('x'.repeat(MAX_TITLE + 1)).ok).toBe(false);
  });
});
