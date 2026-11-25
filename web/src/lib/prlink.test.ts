import { describe, expect, it } from 'vitest';
import { parsePrLink } from './prlink';

describe('parsePrLink', () => {
  it('takes PR URLs with trailing parts and the short form', () => {
    expect(parsePrLink('https://GHE.example/o-1/r.s/pull/12/files#x')).toEqual({ host: 'ghe.example', owner: 'o-1', repo: 'r.s', number: 12 });
    expect(parsePrLink(' o/r#7 ')).toEqual({ host: null, owner: 'o', repo: 'r', number: 7 });
  });
  it('rejects anything else', () => {
    for (const s of ['https://h/o/r/issues/3', 'https://h/o/r/pull/0', 'o/r#x', 'fix the thing', 'o r#1']) expect(parsePrLink(s)).toBeNull();
  });
});
