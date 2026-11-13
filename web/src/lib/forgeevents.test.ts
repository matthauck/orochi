import { describe, expect, it } from 'vitest';
import { activityText, eventText } from './forgeevents';
import type { ForgeStatus } from './types';

describe('activityText', () => {
  it('summarizes traffic and hint outcomes', () => {
    const f = { activity: undefined } as unknown as ForgeStatus;
    expect(activityText(f)).toBeNull();
    f.activity = {
      polls: 9, polls_last_hour: 3, refreshes: 40, refreshes_last_hour: 12, api_requests: 200, api_requests_last_hour: 1500,
      api_not_modified: 50, hints: 30, hints_coalesced: 20, hints_ignored: 4, hints_deferred: 2, dirty_prs: 1,
    };
    expect(activityText(f)).toBe(
      'last hour: 3 syncs, 12 PR refreshes, 1,500 API requests · 25% not modified · 30 hints (20 coalesced, 4 ignored, 2 deferred) · 1 PRs to refetch lazily',
    );
  });
});

describe('eventText', () => {
  it('words each event kind', () => {
    expect(eventText({ kind: 'checks_completed', event: { conclusion: 'failure' } })).toBe('Checks finished: failure');
    expect(eventText({ kind: 'review_submitted', event: { state: 'changes_requested', author: 'x' } })).toBe('Review: changes requested by @x');
    expect(eventText({ kind: 'comment_added', event: { author: 'x', inline: false } })).toBe('Comment by @x');
    expect(eventText({ kind: 'pushed_to_pr', event: {} })).toBe('New commits pushed');
    expect(eventText({ kind: 'pr_merged', event: {} })).toBe('Merged');
  });
});
