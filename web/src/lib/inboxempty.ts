import type { ForgeStatus } from './types';

/** What an empty inbox can honestly say. Only `zero` claims there is nothing to do. */
export type InboxEmpty =
  | { kind: 'loading' }
  | { kind: 'offline' }
  | { kind: 'syncing'; hosts: string[] }
  | { kind: 'not_synced'; hosts: string[] }
  | { kind: 'sync_failed'; hosts: string[]; error: string | null }
  | { kind: 'zero'; prs: boolean };

export interface InboxEmptyInput {
  loaded: boolean;
  conn: 'connecting' | 'open' | 'closed';
  forges: ForgeStatus[];
}

export function inboxEmptyState({ loaded, conn, forges }: InboxEmptyInput): InboxEmpty {
  if (!loaded) return { kind: 'loading' };
  if (conn !== 'open') return { kind: 'offline' };
  const enabled = forges.filter((f) => f.enabled);
  const neverSynced = enabled.filter((f) => !f.last_poll_at || f.last_poll_ok === null);
  // Manual forges (interval 0) that are idle have simply not been asked to sync yet.
  const manual = neverSynced.filter((f) => f.interval_secs === 0 && !f.polling);
  const syncing = neverSynced.filter((f) => !manual.includes(f));
  if (syncing.length) return { kind: 'syncing', hosts: syncing.map((f) => f.host) };
  if (manual.length) return { kind: 'not_synced', hosts: manual.map((f) => f.host) };
  const failed = enabled.filter((f) => f.last_poll_ok === false);
  if (failed.length) {
    return { kind: 'sync_failed', hosts: failed.map((f) => f.host), error: failed[0].last_error };
  }
  return { kind: 'zero', prs: enabled.length > 0 };
}
