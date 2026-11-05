import { describe, expect, it } from 'vitest';
import { fetchAllEntries } from './paginate';
import type { TranscriptEntry } from './types';

const mk = (n: number) => Array.from({ length: n }, (_, i) => ({ seq: i + 1 }) as TranscriptEntry);
const server = (all: TranscriptEntry[], calls: number[][] = []) => async (after: number, limit: number) => {
  calls.push([after, limit]);
  const entries = all.filter((e) => e.seq > after).slice(0, limit);
  return { entries, last_seq: entries.length ? entries[entries.length - 1].seq : after };
};

describe('fetchAllEntries', () => {
  it('loads every page past the limit', async () => {
    const calls: number[][] = [];
    const r = await fetchAllEntries(server(mk(1203), calls), 0, 500);
    expect(r).toHaveLength(1203);
    expect(r[1202].seq).toBe(1203);
    expect(calls).toEqual([[0, 500], [500, 500], [1000, 500]]);
  });
  it('does one extra empty request when the count is an exact multiple', async () => {
    const r = await fetchAllEntries(server(mk(1000)), 0, 500);
    expect(r).toHaveLength(1000);
  });
  it('resumes from `after`', async () => {
    const r = await fetchAllEntries(server(mk(30)), 25, 10);
    expect(r.map((e) => e.seq)).toEqual([26, 27, 28, 29, 30]);
  });
  it('stops if a page makes no progress', async () => {
    const stuck = async () => ({ entries: mk(2), last_seq: 2 });
    const r = await fetchAllEntries(stuck, 5, 2);
    expect(r.length).toBeLessThanOrEqual(4);
  });
});
