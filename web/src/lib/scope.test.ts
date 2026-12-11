import { describe, expect, it } from 'vitest';
import {
  FULL_WHOAMI, commandAllowedFor, initialReauth, normalizeWhoami, onAuthorized, onUnauthorized,
  REAUTH_GRACE_MS, REAUTH_MIN_GAP_MS,
} from './scope';
import { REGISTRY } from './commands';

describe('re-auth throttle', () => {
  it('plain browser: show the paste page at once, never post', () => {
    expect(onUnauthorized(initialReauth(), 1000, false)).toMatchObject({ post: false, showPaste: true });
  });
  it('native shell: first 401 posts and hides the page', () => {
    expect(onUnauthorized(initialReauth(), 1000, true)).toMatchObject({ post: true, showPaste: false });
  });
  it('posts at most once per 10s', () => {
    const s = onUnauthorized(initialReauth(), 0, true).state;
    const a = onUnauthorized(s, REAUTH_MIN_GAP_MS - 1, true);
    expect(a.post).toBe(false);
    expect(onUnauthorized(a.state, REAUTH_MIN_GAP_MS, true).post).toBe(true);
  });
  it('shows the page when 401s continue past the grace period', () => {
    const s = onUnauthorized(initialReauth(), 0, true).state;
    expect(onUnauthorized(s, REAUTH_GRACE_MS - 1, true).showPaste).toBe(false);
    expect(onUnauthorized(s, REAUTH_GRACE_MS, true).showPaste).toBe(true);
  });
  it('a success resets the episode', () => {
    const s = onAuthorized(onUnauthorized(initialReauth(), 0, true).state);
    expect(onUnauthorized(s, REAUTH_GRACE_MS + 5, true).showPaste).toBe(false);
  });
});

describe('scope', () => {
  it('normalizes whoami, defaulting to full', () => {
    expect(normalizeWhoami({ client: 'ios', scope: 'mobile', credential: 'session' })).toEqual({ client: 'ios', scope: 'mobile', credential: 'session' });
    expect(normalizeWhoami({})).toMatchObject({ client: null, scope: 'full' });
    expect(FULL_WHOAMI.scope).toBe('full');
  });
  it('filters shell and permission commands for mobile only', () => {
    for (const id of ['permission.allow', 'permission.deny', 'shell.stop', 'task.delete', 'claude.login']) {
      expect(commandAllowedFor('mobile', id), id).toBe(false);
      expect(commandAllowedFor('full', id), id).toBe(true);
    }
    expect(commandAllowedFor('mobile', 'task.interrupt')).toBe(true);
  });
  it('every blocked id names a real command', () => {
    for (const id of ['permission.allow', 'permission.deny', 'shell.send_last', 'shell.stop', 'task.delete', 'claude.login']) {
      expect(REGISTRY.has(id), id).toBe(true);
    }
  });
});
