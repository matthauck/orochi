import { flushSync, mount, unmount } from 'svelte';
import { afterEach, describe, expect, it } from 'vitest';
import { store } from '../lib/app.svelte';
import type { ClaudeAuthStatus, ClaudeLoginFlow } from '../lib/types';
import ClaudeLogin from './ClaudeLogin.svelte';

const flow = (state: ClaudeLoginFlow['state']): ClaudeLoginFlow =>
  ({ id: 'L1', state, console: false, started_at: '2026-01-01T00:00:00Z', message: state === 'succeeded' ? 'Login successful.' : null });
const ok: ClaudeAuthStatus = { logged_in: true, auth_method: 'claude.ai', email: 'a@b.c' };

let app: ReturnType<typeof mount> | undefined;
const show = (s: ClaudeAuthStatus) => {
  store.claudeAuth = s;
  app ??= mount(ClaudeLogin, { target: document.body });
  flushSync();
};
const buttons = () => [...document.querySelectorAll<HTMLButtonElement>('.row.end button')].map((b) => b.textContent!.trim().replace(/\s+/g, ' '));
const primary = () => document.querySelector('.row.end button.primary')?.textContent?.trim();

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  store.claudeAuth = null;
});

describe('ClaudeLogin', () => {
  it('ends a sign-in with Done, not with another sign-in', () => {
    show({ ...ok, logged_in: false, login: flow('awaiting_code') });
    show({ ...ok, login: flow('succeeded') });
    expect(document.body.textContent).toContain('Login successful.');
    expect(document.body.textContent).not.toContain('Signing in again');
    expect(buttons()).toEqual(['Done']);
    expect(document.activeElement?.textContent).toBe('Done');
  });

  it('still offers a new sign-in when reopened later, without pushing it', () => {
    show({ ...ok, login: flow('succeeded') });
    expect(document.body.textContent).not.toContain('Login successful.');
    expect(buttons()).toContain('Sign in again');
    expect(primary()).toBeUndefined();
  });

  it('leads with signing in when the login needs it', () => {
    show({ ...ok, expired: true });
    expect(primary()).toBe('Sign in again');
    show({ logged_in: false });
    expect(primary()).toBe('Sign in');
    show({ ...ok, login: flow('failed') });
    expect(primary()).toBe('Try again');
  });
});
