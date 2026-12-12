import type { CodexAuthStatus, CodexLoginFlow } from './types';

/** A sign-in still running (not finished, not cancelled). */
export function loginActive(f: CodexLoginFlow | null | undefined): boolean {
  return !!f && (f.state === 'starting' || f.state === 'awaiting_sign_in');
}

/** The header chip for the host's Codex login: only while a sign-in waits or the check failed (most people never use codex, so signed out is not nagged about). */
export function codexChip(s: CodexAuthStatus | null): { text: string; tip: string; tone: 'warn' | 'error' } | null {
  if (!s?.available) return null;
  if (loginActive(s.login)) return { text: 'Codex sign-in', tip: 'A Codex sign-in is waiting on the host: open it to finish', tone: 'warn' };
  if (s.error) return { text: 'Codex?', tip: `Could not check the host's Codex login: ${s.error}`, tone: 'warn' };
  return null;
}

/** One line on the current login, for the dialog. */
export function accountLine(s: CodexAuthStatus): string {
  if (!s.available) return 'Codex is not installed on the host.';
  if (s.error) return `Could not check: ${s.error}`;
  if (!s.logged_in) return 'Not signed in.';
  const how = s.auth_method === 'api_key' ? ' (API key)' : s.plan ? ` (ChatGPT ${s.plan})` : '';
  return `${s.email ? `Signed in as ${s.email}` : 'Signed in'}${how}.`;
}

/** The host has Codex but is not signed in. Unlike the header chip this is for the moment someone picks an OpenAI model. */
export function codexSignedOut(s: CodexAuthStatus | null | undefined): boolean {
  return !!s?.available && !s.logged_in && !s.error && !loginActive(s.login);
}
