// Transcript pagination: GET /transcript returns entries with seq > after, at most `limit`.

import type { TranscriptEntry } from './types';

export type TranscriptPage = { entries: TranscriptEntry[]; last_seq: number };

/**
 * Fetch every entry with seq > `after`, page by page. A full page means there may be more, so the next
 * page starts after the last *returned* entry. Stops on a short page or when a page makes no progress.
 */
export async function fetchAllEntries(
  page: (after: number, limit: number) => Promise<TranscriptPage>,
  after = 0,
  limit = 500,
): Promise<TranscriptEntry[]> {
  const out: TranscriptEntry[] = [];
  let cursor = after;
  for (;;) {
    const r = await page(cursor, limit);
    out.push(...r.entries);
    const last = r.entries.length ? Math.max(...r.entries.map((e) => e.seq)) : cursor;
    if (r.entries.length < limit || last <= cursor) return out;
    cursor = last;
  }
}
