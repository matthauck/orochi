import type { ClaudeAuthStatus, ClaudeLoginFlow } from './types';

/** A login flow still running (not finished, not cancelled). */
export function loginActive(f: ClaudeLoginFlow | null | undefined): boolean {
  return !!f && (f.state === 'starting' || f.state === 'awaiting_code' || f.state === 'verifying');
}

/** The header chip for the host's Claude login: only when something needs the user. */
export function claudeChip(s: ClaudeAuthStatus | null): { text: string; tip: string; tone: 'warn' | 'error' } | null {
  if (!s) return null;
  const refused = s.rejected ? `Claude's login on the host stopped working (${s.rejected})` : '';
  if (loginActive(s.login)) {
    const tip = `${refused ? `${refused}. ` : ''}A Claude sign-in is waiting on the host: open it to finish`;
    return { text: 'Claude sign-in', tip, tone: s.logged_in ? 'warn' : 'error' };
  }
  if (s.error) return { text: 'Claude?', tip: `Could not check the host's Claude login: ${s.error}`, tone: 'warn' };
  if (!s.logged_in) {
    const why = refused || 'Claude Code on the host is not signed in';
    return { text: 'Claude signed out', tip: `${why}: agents cannot run. Click to sign in.`, tone: 'error' };
  }
  return null;
}

/** One line on the current login, for the dialog. */
export function accountLine(s: ClaudeAuthStatus): string {
  if (s.error) return `Could not check: ${s.error}`;
  const how = s.auth_method && s.auth_method !== 'none' ? ` (${s.auth_method})` : '';
  if (s.rejected) return `The login${s.email ? ` of ${s.email}` : ''}${how} no longer works: ${s.rejected}`;
  if (!s.logged_in) return 'Not signed in.';
  const who = s.email ? `Signed in as ${s.email}` : 'Signed in';
  return `${who}${how}.`;
}
