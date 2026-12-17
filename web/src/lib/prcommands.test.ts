import { describe, expect, it } from 'vitest';
import { changedPrCommands, prCommandError, prMessage } from './prcommands';
import type { PrCommands } from './types';

const url = 'https://x/o/r/pull/7';

describe('prMessage', () => {
  it('mirrors the daemon: slash commands, punctuation, plain one-liners', () => {
    expect(prMessage('Review this PR', url)).toBe(`Review this PR: ${url}`);
    expect(prMessage(' /review-pr ', url)).toBe(`/review-pr ${url}`);
    expect(prMessage('Please review:', url)).toBe(`Please review: ${url}`);
    expect(prMessage('Look again.', url)).toBe(`Look again. ${url}`);
    expect(prMessage('', url)).toBe(url);
  });
});

describe('changedPrCommands', () => {
  const saved: PrCommands = {
    review: 'Review this PR', re_review: 'Re-review this PR', respond: 'r', ci_finished: 'c', conflicts: 'x',
    defaults: { review: 'Review this PR', re_review: 'Re-review this PR', respond: 'r', ci_finished: 'c', conflicts: 'x' }, path: '/c.toml',
  };
  it('sends only edited keys, trimmed', () => {
    expect(changedPrCommands(saved, { review: ' Review this PR ', re_review: '/rr', respond: 'r', ci_finished: '', conflicts: 'x' })).toEqual({ re_review: '/rr', ci_finished: '' });
  });
});

describe('prCommandError', () => {
  it('refuses variables and newlines', () => {
    expect(prCommandError('Review {{pr.url}}')).toMatch(/Static/);
    expect(prCommandError('a\nb')).toMatch(/One line/);
    expect(prCommandError('/review-pr')).toBeNull();
  });
});
