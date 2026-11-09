import { describe, expect, it } from 'vitest';
import { removalCopy, reviewRequestActions } from './reviewrequest';

describe('reviewRequestActions', () => {
  it('offers decline only when personally requested', () => {
    expect(reviewRequestActions({ review_requested: true, state: 'open' })).toEqual({ decline: true, teams: [] });
    expect(reviewRequestActions({ review_requested: false, state: 'open' })).toEqual({ decline: false, teams: [] });
  });
  it('offers one removal per requested team of mine', () => {
    expect(reviewRequestActions({ review_requested: false, state: 'open', my_requested_teams: ['core', 'ops'] }).teams).toEqual(['core', 'ops']);
  });
  it('offers nothing on closed or missing PRs', () => {
    expect(reviewRequestActions({ review_requested: true, state: 'merged', my_requested_teams: ['core'] })).toEqual({ decline: false, teams: [] });
    expect(reviewRequestActions(null)).toEqual({ decline: false, teams: [] });
  });
});

describe('removalCopy', () => {
  it('names the team and warns about teammates', () => {
    const c = removalCopy('core');
    expect(c.title).toContain('team/core');
    expect(c.body).toContain("teammates' inboxes");
  });
  it('words the personal decline', () => {
    expect(removalCopy(null).button).toBe('Decline review');
  });
});
