// Rewind and fork (docs/api.md "Rewind and fork"): which transcript entries were rewound, which messages are points
// to go back to, and what the collapsed rewound ranges say.

import type { TranscriptEntry } from './types';

type Entry = TranscriptEntry;
export type RewindEntry = Extract<Entry, { type: 'rewind' }>;
type UserEntry = Extract<Entry, { type: 'user_message' }>;

/** The task's `rewind` entries, ascending by seq. */
export function rewindsOf(entries: readonly Entry[] | undefined): RewindEntry[] {
  return (entries ?? []).filter((e): e is RewindEntry => e.type === 'rewind');
}

/** The rewinds whose range holds `seq` (outermost first: a later rewind can swallow an earlier one). */
export function rewindsHolding(seq: number, rewinds: readonly RewindEntry[]): RewindEntry[] {
  return rewinds.filter((r) => r.from_seq <= seq && seq <= r.to_seq).sort((a, b) => b.seq - a.seq);
}

/** Is `seq` no longer part of the agent's conversation? */
export const isRewound = (seq: number, rewinds: readonly RewindEntry[]) => rewinds.some((r) => r.from_seq <= seq && seq <= r.to_seq);

/** Shown unless a rewind holding it is collapsed (`open[rewind seq]` not set). */
export const shownWithRewinds = (seq: number, rewinds: readonly RewindEntry[], open: Record<number, boolean>) =>
  rewindsHolding(seq, rewinds).every((r) => open[r.seq]);

/**
 * Can the conversation go back to before this entry? A user message the agent saw that started a turn (not queued,
 * withdrawn or steered mid-turn). The daemon has the last word (an old message may have no checkpoint).
 */
export function isPoint(e: Entry): e is UserEntry {
  return e.type === 'user_message' && !e.queued && !e.withdrawn && !e.steered;
}

/** Points of the transcript, newest first; `live` = only those not rewound (what rewind can go back to). */
export function points(entries: readonly Entry[] | undefined, live: boolean): UserEntry[] {
  const list = entries ?? [];
  const rw = rewindsOf(list);
  return list.filter(isPoint).filter((e) => !live || !isRewound(e.seq, rw)).reverse();
}

/** One line for a message in a picker: its first non-empty line, cut. */
export function pointLabel(text: string, max = 90): string {
  const line = text.split('\n').map((l) => l.trim()).find((l) => l) ?? '(attachments only)';
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

/** Summary of a collapsed rewound range: how much it holds and what came back. */
export function rewindSummary(r: RewindEntry, entries: readonly Entry[]): string {
  const inside = entries.filter((e) => e.seq >= r.from_seq && e.seq <= r.to_seq);
  const msgs = inside.filter((e) => e.type === 'user_message' && !e.notice).length;
  const what = `${msgs} message${msgs === 1 ? '' : 's'}`;
  const to = r.turn === 0 ? 'the start' : `turn ${r.turn}`;
  return `Rewound ${what} · back to ${to}${r.code ? ', files restored' : ''}`;
}
