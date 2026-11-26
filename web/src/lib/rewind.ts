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

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** When a message was sent, for a picker: local clock time (with the date when not today) and how long ago. */
export function pointWhen(ts: string, now: number): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return '';
  const n = new Date(now);
  const pad = (x: number) => String(x).padStart(2, '0');
  const clock = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const today = d.getFullYear() === n.getFullYear() && d.getMonth() === n.getMonth() && d.getDate() === n.getDate();
  const day = today ? '' : `${MONTHS[d.getMonth()]} ${d.getDate()}${d.getFullYear() === n.getFullYear() ? '' : ` ${d.getFullYear()}`}, `;
  const s = Math.max(0, Math.floor((now - d.getTime()) / 1000));
  const m = Math.floor(s / 60);
  const h = Math.floor(m / 60);
  const ago = s < 45 ? 'just now' : m < 60 ? `${Math.max(1, m)}m ago` : h < 48 ? `${h}h ago` : `${Math.floor(h / 24)}d ago`;
  return `${day}${clock} · ${ago}`;
}

/** Each point's place in the conversation, oldest = 1 (rewound ones counted too), by seq. */
export function pointNumbers(entries: readonly Entry[] | undefined): Map<number, number> {
  return new Map((entries ?? []).filter(isPoint).map((e, i) => [e.seq, i + 1]));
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
