import type { KeyStatus } from './types';

/** Keys waiting for their passphrase. */
export function lockedKeys(keys: KeyStatus[]): KeyStatus[] {
  return keys.filter((k) => k.state === 'locked');
}

/**
 * The key to ask about unprompted: the first locked one not yet `prompted` on this page.
 * Mobile clients may not unlock (the daemon refuses), so they are never asked.
 */
export function nextUnlockPrompt(keys: KeyStatus[], prompted: ReadonlySet<string>, mobile: boolean): string | null {
  if (mobile) return null;
  return lockedKeys(keys).find((k) => !prompted.has(k.key_file))?.key_file ?? null;
}

/** What a key is used for, in words (`used_by`: `ssh_agent`, `octobot:<forge>`). */
export function usedByText(k: KeyStatus): string {
  const parts = k.used_by.map((u) => (u === 'ssh_agent' ? 'git over ssh for agents' : u.startsWith('octobot:') ? `live PR updates on ${u.slice(8)}` : u));
  return parts.join(' and ');
}

/** The header chip: only when a key needs the user. */
export function keyChip(keys: KeyStatus[]): { text: string; tip: string; tone: 'warn' | 'error'; key: string } | null {
  const bad = keys.find((k) => k.state === 'unusable');
  if (bad) return { text: 'ssh key?', tip: `ssh key ${bad.key_file} cannot be loaded: ${bad.error ?? 'unknown error'}`, tone: 'error', key: bad.key_file };
  const locked = lockedKeys(keys)[0];
  if (locked) return { text: 'ssh key locked', tip: `ssh key ${locked.key_file} is locked (needed for ${usedByText(locked)}). Click to unlock it.`, tone: 'warn', key: locked.key_file };
  return null;
}
