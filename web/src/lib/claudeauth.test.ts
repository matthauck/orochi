import { describe, expect, it } from 'vitest';
import { accountLine, claudeChip, loginActive } from './claudeauth';
import type { ClaudeAuthStatus, ClaudeLoginFlow } from './types';

const flow = (state: ClaudeLoginFlow['state']): ClaudeLoginFlow => ({ id: 'L1', state, console: false, started_at: '2026-01-01T00:00:00Z' });
const ok: ClaudeAuthStatus = { logged_in: true, auth_method: 'claude.ai', email: 'a@b.c' };

describe('claude auth', () => {
  it('shows a chip only when something needs the user', () => {
    expect(claudeChip(null)).toBeNull();
    expect(claudeChip(ok)).toBeNull();
    expect(claudeChip({ ...ok, login: flow('succeeded') })).toBeNull();
    expect(claudeChip({ logged_in: false })?.tone).toBe('error');
    expect(claudeChip({ logged_in: false, error: 'boom' })?.text).toBe('Claude?');
    expect(claudeChip({ ...ok, login: flow('awaiting_code') })?.text).toBe('Claude sign-in');
    const refused = { ...ok, logged_in: false, rejected: 'Failed to authenticate' };
    expect(claudeChip(refused)?.text).toBe('Claude signed out');
    expect(claudeChip(refused)?.tip).toContain('Failed to authenticate');
    expect(claudeChip({ ...refused, login: flow('awaiting_code') })?.tone).toBe('error');
  });

  it('knows which flows are still running', () => {
    expect(loginActive(null)).toBe(false);
    expect(loginActive(flow('starting'))).toBe(true);
    expect(loginActive(flow('verifying'))).toBe(true);
    expect(loginActive(flow('failed'))).toBe(false);
  });

  it('describes the account', () => {
    expect(accountLine(ok)).toBe('Signed in as a@b.c (claude.ai).');
    expect(accountLine({ logged_in: true, auth_method: 'none' })).toBe('Signed in.');
    expect(accountLine({ logged_in: false })).toBe('Not signed in.');
    expect(accountLine({ logged_in: false, error: 'x' })).toBe('Could not check: x');
    expect(accountLine({ ...ok, logged_in: false, rejected: 'Expired.' })).toBe('The login of a@b.c (claude.ai) no longer works: Expired.');
  });
});
