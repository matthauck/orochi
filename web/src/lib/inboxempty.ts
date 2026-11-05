import type { ForgeStatus } from './types';

/** What an empty inbox can honestly say. Only `zero` claims there is nothing to do. */
export type InboxEmpty =
  | { kind: 'loading' }
  | { kind: 'offline' }
  | { kind: 'syncing'; hosts: string[] }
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
  if (neverSynced.length) return { kind: 'syncing', hosts: neverSynced.map((f) => f.host) };
  const failed = enabled.filter((f) => f.last_poll_ok === false);
  if (failed.length) {
    return { kind: 'sync_failed', hosts: failed.map((f) => f.host), error: failed[0].last_error };
  }
  return { kind: 'zero', prs: enabled.length > 0 };
}
