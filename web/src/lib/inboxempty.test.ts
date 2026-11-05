import { describe, expect, it } from 'vitest';
import { inboxEmptyState } from './inboxempty';
import type { ForgeStatus } from './types';

function forge(p: Partial<ForgeStatus> = {}): ForgeStatus {
  return {
    id: 'github', kind: 'github', host: 'github.com', enabled: true, me: 'me', interval_secs: 60,
    polling: false, last_poll_at: '2026-11-05T10:00:00Z', last_poll_ok: true, last_error: null,
    last_poll_ms: 100, next_poll_at: null, rate_limit: null, pr_count: 0, poll_errors: [], ...p,
  };
}
const base = { loaded: true, conn: 'open' as const };

describe('inboxEmptyState', () => {
  it('does not claim zero before the first load', () => {
    expect(inboxEmptyState({ ...base, loaded: false, forges: [] }).kind).toBe('loading');
  });
  it('does not claim zero while disconnected', () => {
    expect(inboxEmptyState({ ...base, conn: 'connecting', forges: [forge()] }).kind).toBe('offline');
    expect(inboxEmptyState({ ...base, conn: 'closed', forges: [forge()] }).kind).toBe('offline');
  });
  it('waits for every enabled forge to finish its first sync', () => {
    const s = inboxEmptyState({ ...base, forges: [forge(), forge({ host: 'ghe.example', last_poll_at: null, last_poll_ok: null, polling: true })] });
    expect(s).toEqual({ kind: 'syncing', hosts: ['ghe.example'] });
  });
  it('says not synced for an idle manual forge that never polled', () => {
    const m = forge({ host: 'ghe.example', interval_secs: 0, last_poll_at: null, last_poll_ok: null });
    expect(inboxEmptyState({ ...base, forges: [m] })).toEqual({ kind: 'not_synced', hosts: ['ghe.example'] });
    expect(inboxEmptyState({ ...base, forges: [{ ...m, polling: true }] })).toEqual({ kind: 'syncing', hosts: ['ghe.example'] });
  });
  it('reports a failed last sync instead of zero', () => {
    const s = inboxEmptyState({ ...base, forges: [forge({ last_poll_ok: false, last_error: 'HTTP 401' })] });
    expect(s).toEqual({ kind: 'sync_failed', hosts: ['github.com'], error: 'HTTP 401' });
  });
  it('ignores disabled forges', () => {
    const s = inboxEmptyState({ ...base, forges: [forge({ enabled: false, last_poll_at: null, last_poll_ok: null })] });
    expect(s).toEqual({ kind: 'zero', prs: false });
  });
  it('claims zero once loaded, connected and synced', () => {
    expect(inboxEmptyState({ ...base, forges: [forge()] })).toEqual({ kind: 'zero', prs: true });
    expect(inboxEmptyState({ ...base, forges: [] })).toEqual({ kind: 'zero', prs: false });
  });
});
