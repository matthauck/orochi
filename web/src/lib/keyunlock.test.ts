import { describe, expect, it } from 'vitest';
import { keyChip, lockedKeys, nextUnlockPrompt, usedByText } from './keyunlock';
import type { KeyStatus } from './types';

const key = (key_file: string, state: KeyStatus['state'], used_by = ['ssh_agent']): KeyStatus => ({
  key_file, state, used_by, since: '2026-01-01T00:00:00Z', error: state === 'unusable' ? 'no such file' : null,
});

describe('key unlock', () => {
  const keys = [key('a', 'unlocked'), key('b', 'locked'), key('c', 'locked', ['octobot:github'])];

  it('lists keys waiting for a passphrase', () => {
    expect(lockedKeys(keys).map((k) => k.key_file)).toEqual(['b', 'c']);
  });

  it('prompts once per key, never on mobile', () => {
    expect(nextUnlockPrompt(keys, new Set(), false)).toBe('b');
    expect(nextUnlockPrompt(keys, new Set(['b']), false)).toBe('c');
    expect(nextUnlockPrompt(keys, new Set(['b', 'c']), false)).toBeNull();
    expect(nextUnlockPrompt(keys, new Set(), true)).toBeNull();
  });

  it('words what a key is for', () => {
    expect(usedByText(key('k', 'locked', ['octobot:github', 'ssh_agent']))).toBe('live PR updates on github and git over ssh for agents');
  });

  it('shows a chip only when a key needs the user', () => {
    expect(keyChip([key('a', 'unlocked')])).toBeNull();
    expect(keyChip(keys)?.text).toBe('ssh key locked');
    expect(keyChip([...keys, key('d', 'unusable')])?.tone).toBe('error');
  });
});
