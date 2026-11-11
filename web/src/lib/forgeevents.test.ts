import { describe, expect, it } from 'vitest';
import { eventText } from './forgeevents';

describe('eventText', () => {
  it('words each event kind', () => {
    expect(eventText({ kind: 'checks_completed', event: { conclusion: 'failure' } })).toBe('Checks finished: failure');
    expect(eventText({ kind: 'review_submitted', event: { state: 'changes_requested', author: 'x' } })).toBe('Review: changes requested by @x');
    expect(eventText({ kind: 'comment_added', event: { author: 'x', inline: false } })).toBe('Comment by @x');
    expect(eventText({ kind: 'pushed_to_pr', event: {} })).toBe('New commits pushed');
    expect(eventText({ kind: 'pr_merged', event: {} })).toBe('Merged');
  });
});
