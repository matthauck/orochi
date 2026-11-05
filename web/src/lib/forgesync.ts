// Sync summary across the enabled forges (manual-poll aware: `interval_secs === 0` never polls on a timer).

import type { ForgeStatus } from './types';

export interface SyncSummary {
  any: boolean;
  polling: boolean;
  /** Every enabled forge is manual (interval 0). */
  manual: boolean;
  /** Oldest "last poll" across forges that have one: the honest "synced at". Null when any forge never synced. */
  syncedAt: string | null;
  neverSynced: boolean;
}

export function syncSummary(forges: ForgeStatus[]): SyncSummary {
  const en = forges.filter((f) => f.enabled);
  const times = en.map((f) => f.last_poll_at).filter((x): x is string => !!x).sort();
  const never = en.some((f) => !f.last_poll_at);
  return {
    any: en.length > 0,
    polling: en.some((f) => f.polling),
    manual: en.length > 0 && en.every((f) => f.interval_secs === 0),
    syncedAt: never ? null : (times[0] ?? null),
    neverSynced: never,
  };
}

/** Lowest rate-limit headroom across forges, and whether it is under 10%. */
export function rateInfo(forges: ForgeStatus[]) {
  const r = forges.filter((f) => f.enabled).flatMap((f) => (f.rate_limit ? [f.rate_limit] : []))
    .sort((a, b) => a.remaining / a.limit - b.remaining / b.limit)[0] ?? null;
  return r ? { ...r, low: r.limit > 0 && r.remaining / r.limit < 0.1 } : null;
}

/** "3m ago" / "just now" for an age string from relTime. */
export const agoText = (rel: string) => (rel === 'now' ? 'just now' : `${rel} ago`);
