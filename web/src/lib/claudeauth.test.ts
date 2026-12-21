import { describe, expect, it } from 'vitest';
import { accountLine, claudeChip, isAuthError, loginActive, offerSignIn } from './claudeauth';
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
    const expired = { ...ok, expired: true };
    expect(claudeChip(expired)).toMatchObject({ text: 'Claude login expired', tone: 'warn' });
    expect(claudeChip({ ...expired, login: flow('awaiting_code') })).toMatchObject({ text: 'Claude sign-in', tone: 'warn' });
    expect(claudeChip({ ...expired, logged_in: false, rejected: 'x' })?.text).toBe('Claude signed out');
    const refused = { ...ok, logged_in: false, rejected: 'Failed to authenticate' };
    expect(claudeChip(refused)?.text).toBe('Claude signed out');
    expect(claudeChip(refused)?.tip).toContain('Failed to authenticate');
    expect(claudeChip({ ...refused, login: flow('awaiting_code') })?.tone).toBe('error');
  });

  it('offers a sign-in on auth errors while the host needs one', () => {
    const msg = 'Failed to authenticate: this login reached its time limit and cannot be renewed. Run `claude auth login` to sign in again';
    expect(isAuthError(msg)).toBe(true);
    expect(isAuthError('Invalid API key · Please run /login')).toBe(true);
    expect(isAuthError('Claude AI usage limit reached|1759280400')).toBe(false);
    expect(offerSignIn(msg, null)).toBe(true);
    expect(offerSignIn(msg, { ...ok, logged_in: false, rejected: 'x' })).toBe(true);
    expect(offerSignIn(msg, { ...ok, login: flow('awaiting_code') })).toBe(true);
    expect(offerSignIn(msg, { ...ok, expired: true })).toBe(true);
    expect(offerSignIn(msg, ok)).toBe(false);
    expect(offerSignIn('API Error: 500', { logged_in: false })).toBe(false);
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
    expect(accountLine({ ...ok, expired: true })).toContain('The login of a@b.c (claude.ai) has expired.');
    expect(accountLine({ ...ok, logged_in: false, rejected: 'Expired.' })).toBe('The login of a@b.c (claude.ai) no longer works: Expired.');
  });
});
