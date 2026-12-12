import { describe, expect, it } from 'vitest';
import { accountLine, codexChip, loginActive } from './codexauth';
import type { CodexAuthStatus, CodexLoginFlow } from './types';

const flow = (state: CodexLoginFlow['state']): CodexLoginFlow => ({ id: 'L1', state, method: 'device_code', started_at: '2026-01-01T00:00:00Z' });
const status = (o: Partial<CodexAuthStatus> = {}): CodexAuthStatus => ({ available: true, logged_in: true, ...o });

describe('codexauth', () => {
  it('a sign-in is active until it finishes', () => {
    expect(['starting', 'awaiting_sign_in'].map((s) => loginActive(flow(s as CodexLoginFlow['state'])))).toEqual([true, true]);
    expect(loginActive(flow('succeeded'))).toBe(false);
    expect(loginActive(flow('failed'))).toBe(false);
    expect(loginActive(null)).toBe(false);
  });
  it('the chip shows only for a waiting sign-in or a failed check', () => {
    expect(codexChip(null)).toBeNull();
    expect(codexChip(status({ available: false }))).toBeNull();
    expect(codexChip(status({ logged_in: false }))).toBeNull();
    expect(codexChip(status({ logged_in: false, login: flow('awaiting_sign_in') }))?.text).toBe('Codex sign-in');
    expect(codexChip(status({ logged_in: false, error: 'boom' }))?.text).toBe('Codex?');
  });
  it('describes the account', () => {
    expect(accountLine(status({ email: 'a@b.c', plan: 'plus', auth_method: 'chatgpt' }))).toBe('Signed in as a@b.c (ChatGPT plus).');
    expect(accountLine(status({ logged_in: false }))).toBe('Not signed in.');
    expect(accountLine(status({ available: false, logged_in: false }))).toBe('Codex is not installed on the host.');
  });
});

import { codexSignedOut } from './codexauth';
describe('codexSignedOut', () => {
  const base = { available: true, logged_in: false, checked_at: '' };
  it('is true only for an installed, signed-out, idle host', () => {
    expect(codexSignedOut(base)).toBe(true);
    expect(codexSignedOut({ ...base, available: false })).toBe(false);
    expect(codexSignedOut({ ...base, logged_in: true })).toBe(false);
    expect(codexSignedOut({ ...base, error: 'boom' })).toBe(false);
    expect(codexSignedOut({ ...base, login: { id: 'x', method: 'browser', state: 'awaiting_sign_in' } as never })).toBe(false);
    expect(codexSignedOut(null)).toBe(false);
  });
});
