import type { ClaudeAuthStatus, ClaudeLoginFlow } from './types';

/** A login flow still running (not finished, not cancelled). */
export function loginActive(f: ClaudeLoginFlow | null | undefined): boolean {
  return !!f && (f.state === 'starting' || f.state === 'awaiting_code' || f.state === 'verifying');
}

/** Whether a turn error says the host's login is unusable (mirrors `is_auth_error` in
 *  `orochi-core`): `Failed to authenticate: ...`, an expired OAuth token, `Please run /login`. */
export function isAuthError(text: string): boolean {
  const m = text.toLowerCase();
  return ['failed to authenticate', 'authentication_error', 'oauth token has expired', 'oauth token has been revoked',
    'invalid api key', 'not logged in', 'please run /login', 'run `claude auth login`'].some((p) => m.includes(p));
}

/** Offer "Sign in" on an auth error in the transcript: only while the host still needs it
 *  (old errors stay in the transcript after the login is fixed). */
export function offerSignIn(text: string, s: ClaudeAuthStatus | null): boolean {
  return isAuthError(text) && (!s || !s.logged_in || !!s.expired || loginActive(s.login));
}

/** The header chip for the host's Claude login: only when something needs the user. */
export function claudeChip(s: ClaudeAuthStatus | null): { text: string; tip: string; tone: 'warn' | 'error' } | null {
  if (!s) return null;
  const problem = s.rejected
    ? `Claude's login on the host stopped working (${s.rejected})`
    : s.expired ? "Claude's login on the host has expired" : '';
  if (loginActive(s.login)) {
    const tip = `${problem ? `${problem}. ` : ''}A Claude sign-in is waiting on the host: open it to finish`;
    return { text: 'Claude sign-in', tip, tone: s.logged_in ? 'warn' : 'error' };
  }
  if (s.error) return { text: 'Claude?', tip: `Could not check the host's Claude login: ${s.error}`, tone: 'warn' };
  if (!s.logged_in) {
    const why = problem || 'Claude Code on the host is not signed in';
    return { text: 'Claude signed out', tip: `${why}: agents cannot run. Click to sign in.`, tone: 'error' };
  }
  if (s.expired) return { text: 'Claude login expired', tip: `${problem}: agents may stop working soon. Click to sign in again.`, tone: 'warn' };
  return null;
}

/** One line on the current login, for the dialog. */
export function accountLine(s: ClaudeAuthStatus): string {
  if (s.error) return `Could not check: ${s.error}`;
  const how = s.auth_method && s.auth_method !== 'none' ? ` (${s.auth_method})` : '';
  if (s.rejected) return `The login${s.email ? ` of ${s.email}` : ''}${how} no longer works: ${s.rejected}`;
  if (!s.logged_in) return 'Not signed in.';
  if (s.expired) return `The login${s.email ? ` of ${s.email}` : ''}${how} has expired. Agents may keep working for a while; sign in again before they stop.`;
  const who = s.email ? `Signed in as ${s.email}` : 'Signed in';
  return `${who}${how}.`;
}
