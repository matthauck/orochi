import { describe, expect, it } from 'vitest';
import { bazelPoolChip } from './bazelpool';
import type { BazelPoolStatus } from './types';

const base: BazelPoolStatus = { mode: 'local', state: 'not_installed', slots: 8, repos: ['r1'], install_version: '1.10.0' };

describe('bazelPoolChip', () => {
  it('asks to install only when a repo uses the local pool', () => {
    const c = bazelPoolChip(base);
    expect(c?.install).toBe(true);
    expect(c?.tip).toContain('orochi install');
    expect(bazelPoolChip({ ...base, repos: [] })).toBeNull();
    expect(bazelPoolChip({ ...base, mode: 'remote' })).toBeNull();
    expect(bazelPoolChip(null)).toBeNull();
  });

  it('shows installs and failures, and stays quiet when healthy', () => {
    expect(bazelPoolChip({ ...base, state: 'installing' })?.tone).toBe('busy');
    const failed = bazelPoolChip({ ...base, state: 'failed', message: 'executor exited (exit status: 3)' });
    expect(failed?.tone).toBe('error');
    expect(failed?.tip).toContain('exit status: 3');
    for (const state of ['idle', 'starting', 'running', 'off'] as const) expect(bazelPoolChip({ ...base, state })).toBeNull();
  });
});
